use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};

use anyhow::{anyhow, Context, Result};
use futures_util::StreamExt;
use percent_encoding::percent_decode_str;
use reqwest::{redirect::Policy, Client, StatusCode};
use scraper::{element_ref::ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::{
    fs::OpenOptions,
    io::AsyncWriteExt,
    sync::{Mutex, Semaphore},
};
use tokio_util::sync::CancellationToken;

static NEXT_JOB_ID: AtomicU64 = AtomicU64::new(1);
static ACTIVE_JOB: OnceLock<Mutex<Option<(u64, CancellationToken)>>> = OnceLock::new();

fn active_job_store() -> &'static Mutex<Option<(u64, CancellationToken)>> {
    ACTIVE_JOB.get_or_init(|| Mutex::new(None))
}

async fn register_active_job(id: u64, token: CancellationToken) {
    let mut guard = active_job_store().lock().await;
    if let Some((_, prev)) = guard.take() {
        prev.cancel();
    }
    *guard = Some((id, token));
}

async fn cancel_current_job() {
    let mut guard = active_job_store().lock().await;
    if let Some((_, token)) = guard.take() {
        token.cancel();
    }
}

async fn clear_active_job(id: u64) {
    let mut guard = active_job_store().lock().await;
    if guard
        .as_ref()
        .map(|(stored_id, _)| *stored_id == id)
        .unwrap_or(false)
    {
        guard.take();
    }
}
use url::Url;

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DownloadRequest {
    pub start_url: String,
    pub file_names: Vec<String>,
    pub download_dir: String,
    pub max_concurrency: Option<usize>,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ProgressUpdate {
    stage: String,
    message: Option<String>,
    current_url: Option<String>,
    filename: Option<String>,
    file_path: Option<String>,
    error: Option<String>,
    target_files: Option<Vec<String>>,
    pending_files: Option<Vec<String>>,
    downloaded_bytes: Option<u64>,
    total_bytes: Option<u64>,
    visited_pages: usize,
    completed: usize,
    in_progress: usize,
    pending: usize,
    total: usize,
}

struct DownloadState {
    app_handle: AppHandle,
    window_label: String,
    client: Client,
    semaphore: Arc<Semaphore>,
    visited: Mutex<HashSet<String>>,
    pending: Mutex<HashSet<String>>,
    base_url: Url,
    base_path: String,
    download_dir: PathBuf,
    total_targets: usize,
    visited_pages: AtomicUsize,
    completed: AtomicUsize,
    in_progress: AtomicUsize,
    cancel_token: CancellationToken,
    job_id: u64,
}

impl DownloadState {
    fn new(
        app_handle: AppHandle,
        window_label: String,
        client: Client,
        base_url: Url,
        download_dir: PathBuf,
        pending_names: HashSet<String>,
        max_concurrency: usize,
        cancel_token: CancellationToken,
        job_id: u64,
    ) -> Self {
        let total_targets = pending_names.len();
        let base_path = base_url.path().to_string();
        Self {
            app_handle,
            window_label,
            client,
            semaphore: Arc::new(Semaphore::new(max_concurrency)),
            visited: Mutex::new(HashSet::new()),
            pending: Mutex::new(pending_names),
            base_url,
            base_path,
            download_dir,
            total_targets,
            visited_pages: AtomicUsize::new(0),
            completed: AtomicUsize::new(0),
            in_progress: AtomicUsize::new(0),
            cancel_token,
            job_id,
        }
    }

    fn counts(&self) -> Counts {
        let visited_pages = self.visited_pages.load(Ordering::SeqCst);
        let completed = self.completed.load(Ordering::SeqCst);
        let in_progress = self.in_progress.load(Ordering::SeqCst);
        let total = self.total_targets;
        let pending = total.saturating_sub(completed.saturating_add(in_progress));
        Counts {
            visited_pages,
            completed,
            in_progress,
            pending,
            total,
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancel_token.is_cancelled()
    }

    fn job_id(&self) -> u64 {
        self.job_id
    }

    async fn emit(&self, mut payload: ProgressUpdate) {
        let counts = self.counts();
        payload.visited_pages = counts.visited_pages;
        payload.completed = counts.completed;
        payload.in_progress = counts.in_progress;
        payload.pending = counts.pending;
        payload.total = counts.total;
        if let Err(err) =
            self.app_handle
                .emit_to(self.window_label.as_str(), "download-progress", payload)
        {
            log::warn!("failed to emit progress event: {err}");
        }
    }

    async fn mark_visited(&self, url: &Url) -> bool {
        let mut visited = self.visited.lock().await;
        visited.insert(url.to_string())
    }

    fn has_pending_targets(&self) -> bool {
        self.counts().pending > 0
    }

    fn is_complete(&self) -> bool {
        self.completed.load(Ordering::SeqCst) >= self.total_targets
    }

    fn is_within_base(&self, url: &Url) -> bool {
        if url.scheme() != self.base_url.scheme() {
            return false;
        }
        if url.host_str() != self.base_url.host_str() {
            return false;
        }
        url.path().starts_with(&self.base_path)
    }

    async fn try_start_download(&self, original_name: &str) -> bool {
        let mut pending = self.pending.lock().await;
        if pending.remove(original_name) {
            self.in_progress.fetch_add(1, Ordering::SeqCst);
            true
        } else {
            false
        }
    }

    async fn restore_pending(&self, original_name: String) {
        self.in_progress.fetch_sub(1, Ordering::SeqCst);
        let mut pending = self.pending.lock().await;
        pending.insert(original_name);
    }

    fn mark_download_success(&self) {
        self.in_progress.fetch_sub(1, Ordering::SeqCst);
        self.completed.fetch_add(1, Ordering::SeqCst);
    }

    async fn handle_download_failure(&self, original_name: String, error: anyhow::Error) {
        self.in_progress.fetch_sub(1, Ordering::SeqCst);
        {
            let mut pending = self.pending.lock().await;
            pending.insert(original_name.clone());
        }
        self.emit(ProgressUpdate {
            stage: "failed".to_string(),
            message: Some(format!("下载 {original_name} 失败")),
            current_url: None,
            filename: Some(original_name.clone()),
            file_path: None,
            error: Some(error.to_string()),
            target_files: None,
            pending_files: None,
            downloaded_bytes: None,
            total_bytes: None,
            visited_pages: 0,
            completed: 0,
            in_progress: 0,
            pending: 0,
            total: 0,
        })
        .await;
    }

    async fn pending_snapshot(&self) -> Vec<String> {
        let pending = self.pending.lock().await;
        let mut list: Vec<String> = pending.iter().cloned().collect();
        list.sort();
        list
    }

    async fn find_matching_target(&self, candidate: &str, display: &str) -> Option<String> {
        let candidate_lower = candidate.to_ascii_lowercase();
        let display_lower = display.to_ascii_lowercase();
        let pending = self.pending.lock().await;
        let result = pending
            .iter()
            .find(|entry| {
                let entry_lower = entry.to_ascii_lowercase();
                entry_lower == candidate_lower || entry_lower == display_lower
            })
            .cloned();
        result
    }

    fn build_file_path(&self, file_url: &Url) -> Result<PathBuf> {
        let rel = self.relative_path(file_url)?;
        let mut target = self.download_dir.clone();
        for segment in rel.split('/') {
            if segment.is_empty() {
                continue;
            }
            let decoded = percent_decode_str(segment)
                .decode_utf8()
                .context("无法解码 URL 片段")?;
            target.push(decoded.as_ref());
        }
        Ok(target)
    }

    fn relative_path(&self, file_url: &Url) -> Result<String> {
        let file_path = file_url.path();
        let mut relative = if file_path.starts_with(&self.base_path) {
            file_path[self.base_path.len()..].to_string()
        } else {
            let trimmed_base = self.base_path.trim_end_matches('/');
            if file_path.starts_with(trimmed_base) {
                file_path[trimmed_base.len()..].to_string()
            } else {
                anyhow::bail!(
                    "文件 URL 超出起始目录: {} (base: {})",
                    file_url,
                    self.base_path
                );
            }
        };
        if relative.starts_with('/') {
            relative = relative.trim_start_matches('/').to_string();
        }
        if relative.is_empty() {
            let file_name = file_url
                .path_segments()
                .and_then(|segments| segments.last())
                .ok_or_else(|| anyhow!("无法确定文件名称"))?;
            relative = file_name.to_string();
        }
        Ok(relative)
    }
}

struct Counts {
    visited_pages: usize,
    completed: usize,
    in_progress: usize,
    pending: usize,
    total: usize,
}

pub async fn start_download(
    app_handle: AppHandle,
    window_label: String,
    request: DownloadRequest,
) -> Result<()> {
    let base_url = normalize_base_url(Url::parse(&request.start_url).context("起始 URL 无效")?);

    let mut dedup = HashSet::new();
    let mut targets = Vec::new();
    for raw in request.file_names.iter() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if dedup.insert(lower) {
            targets.push(trimmed.to_string());
        }
    }
    if targets.is_empty() {
        anyhow::bail!("文件名列表不能为空");
    }

    let max_concurrency = request.max_concurrency.unwrap_or(4).clamp(1, 32);

    let download_dir = PathBuf::from(&request.download_dir);
    if download_dir.exists() {
        if !download_dir.is_dir() {
            anyhow::bail!("下载路径不是有效的目录");
        }
    } else {
        tokio::fs::create_dir_all(&download_dir)
            .await
            .context("无法创建下载目录")?;
    }

    let client = Client::builder()
        .redirect(Policy::limited(10))
        .user_agent("SpecSnap3GPP/0.1")
        .build()
        .context("初始化 HTTP 客户端失败")?;

    let pending_set: HashSet<String> = targets.iter().cloned().collect();

    let job_id = NEXT_JOB_ID.fetch_add(1, Ordering::SeqCst);
    let cancel_token = CancellationToken::new();
    register_active_job(job_id, cancel_token.clone()).await;

    let state = Arc::new(DownloadState::new(
        app_handle,
        window_label,
        client,
        base_url.clone(),
        download_dir,
        pending_set,
        max_concurrency,
        cancel_token,
        job_id,
    ));

    state
        .emit(ProgressUpdate {
            stage: "start".to_string(),
            message: Some(format!(
                "开始遍历: {} (线程数: {})",
                base_url, max_concurrency
            )),
            current_url: Some(base_url.to_string()),
            filename: None,
            file_path: None,
            error: None,
            target_files: Some(targets.clone()),
            pending_files: None,
            downloaded_bytes: None,
            total_bytes: None,
            visited_pages: 0,
            completed: 0,
            in_progress: 0,
            pending: 0,
            total: 0,
        })
        .await;

    let crawl_result = crawl(state.clone(), base_url.clone()).await;

    if let Err(err) = crawl_result {
        clear_active_job(state.job_id()).await;
        return Err(err);
    }

    if state.is_cancelled() {
        let pending_files = state.pending_snapshot().await;
        state
            .emit(ProgressUpdate {
                stage: "cancelled".to_string(),
                message: Some("任务已取消".to_string()),
                current_url: Some(base_url.to_string()),
                filename: None,
                file_path: None,
                error: None,
                target_files: None,
                pending_files: Some(pending_files),
                downloaded_bytes: None,
                total_bytes: None,
                visited_pages: 0,
                completed: 0,
                in_progress: 0,
                pending: 0,
                total: 0,
            })
            .await;
        clear_active_job(state.job_id()).await;
        return Ok(());
    }

    let pending_files = state.pending_snapshot().await;
    let message = if pending_files.is_empty() {
        "所有目标文件均已下载".to_string()
    } else {
        format!("完成遍历，但以下文件未找到: {}", pending_files.join(", "))
    };

    state
        .emit(ProgressUpdate {
            stage: "done".to_string(),
            message: Some(message),
            current_url: Some(base_url.to_string()),
            filename: None,
            file_path: None,
            error: None,
            target_files: None,
            pending_files: Some(pending_files),
            downloaded_bytes: None,
            total_bytes: None,
            visited_pages: 0,
            completed: 0,
            in_progress: 0,
            pending: 0,
            total: 0,
        })
        .await;

    clear_active_job(state.job_id()).await;

    Ok(())
}

pub async fn cancel_download() -> Result<()> {
    cancel_current_job().await;
    Ok(())
}

async fn crawl(state: Arc<DownloadState>, start_url: Url) -> Result<()> {
    let mut stack = vec![start_url];

    while let Some(url) = stack.pop() {
        if state.is_cancelled() {
            break;
        }
        if state.is_complete() {
            break;
        }

        if !state.mark_visited(&url).await {
            continue;
        }

        let permit = state
            .semaphore
            .clone()
            .acquire_owned()
            .await
            .context("获取并发许可失败")?;

        if state.is_cancelled() {
            drop(permit);
            break;
        }

        let response = state
            .client
            .get(url.clone())
            .send()
            .await
            .with_context(|| format!("请求 {} 失败", url))?;
        let status = response.status();
        let text = if status.is_success() {
            response
                .text()
                .await
                .with_context(|| format!("读取 {} 内容失败", url))?
        } else {
            drop(permit);
            match status {
                StatusCode::NOT_FOUND => {
                    state
                        .emit(ProgressUpdate {
                            stage: "page-missing".to_string(),
                            message: Some(format!("页面不存在: {}", url)),
                            current_url: Some(url.to_string()),
                            filename: None,
                            file_path: None,
                            error: Some(status.to_string()),
                            target_files: None,
                            pending_files: None,
                            downloaded_bytes: None,
                            total_bytes: None,
                            visited_pages: 0,
                            completed: 0,
                            in_progress: 0,
                            pending: 0,
                            total: 0,
                        })
                        .await;
                    continue;
                }
                _ => {
                    state
                        .emit(ProgressUpdate {
                            stage: "page-error".to_string(),
                            message: Some(format!("访问 {} 失败: {}", url, status)),
                            current_url: Some(url.to_string()),
                            filename: None,
                            file_path: None,
                            error: Some(status.to_string()),
                            target_files: None,
                            pending_files: None,
                            downloaded_bytes: None,
                            total_bytes: None,
                            visited_pages: 0,
                            completed: 0,
                            in_progress: 0,
                            pending: 0,
                            total: 0,
                        })
                        .await;
                    continue;
                }
            }
        };
        drop(permit);

        state.visited_pages.fetch_add(1, Ordering::SeqCst);
        state
            .emit(ProgressUpdate {
                stage: "page".to_string(),
                message: Some(format!("解析页面 {}", url)),
                current_url: Some(url.to_string()),
                filename: None,
                file_path: None,
                error: None,
                target_files: None,
                pending_files: None,
                downloaded_bytes: None,
                total_bytes: None,
                visited_pages: 0,
                completed: 0,
                in_progress: 0,
                pending: 0,
                total: 0,
            })
            .await;

        let link_entries = extract_link_entries(&state, &url, &text);

        let mut download_tasks = Vec::new();

        for entry in link_entries {
            if state.is_cancelled() {
                break;
            }
            if !state.has_pending_targets() {
                break;
            }

            if entry.is_file {
                let candidate = entry
                    .resolved
                    .path_segments()
                    .and_then(|segments| segments.last())
                    .unwrap_or(entry.display_name.as_str());

                let target_name = match state
                    .find_matching_target(candidate, &entry.display_name)
                    .await
                {
                    Some(value) => value,
                    None => continue,
                };

                if !state.try_start_download(&target_name).await {
                    continue;
                }

                let state_clone = state.clone();
                let url_clone = entry.resolved.clone();
                let file_name = target_name.clone();
                download_tasks.push(tauri::async_runtime::spawn(async move {
                    if state_clone.is_cancelled() {
                        state_clone.restore_pending(file_name.clone()).await;
                        return;
                    }
                    if let Err(err) =
                        download_file(state_clone.clone(), url_clone.clone(), file_name.clone())
                            .await
                    {
                        state_clone.handle_download_failure(file_name, err).await;
                    }
                }));
            } else {
                stack.push(entry.resolved.clone());
            }
        }

        for task in download_tasks {
            if let Err(join_err) = task.await {
                state
                    .emit(ProgressUpdate {
                        stage: "error".to_string(),
                        message: Some(format!("后台任务异常: {join_err}")),
                        current_url: None,
                        filename: None,
                        file_path: None,
                        error: Some(join_err.to_string()),
                        target_files: None,
                        pending_files: None,
                        downloaded_bytes: None,
                        total_bytes: None,
                        visited_pages: 0,
                        completed: 0,
                        in_progress: 0,
                        pending: 0,
                        total: 0,
                    })
                    .await;
            }
        }

        if state.is_cancelled() {
            break;
        }
    }

    Ok(())
}

fn extract_link_entries(state: &DownloadState, base_url: &Url, html: &str) -> Vec<LinkEntry> {
    let document = Html::parse_document(html);
    let row_selector = Selector::parse("table tbody tr").unwrap();
    let link_selector = Selector::parse("a").unwrap();

    let mut anchors: Vec<ElementRef<'_>> = document
        .select(&row_selector)
        .filter_map(|row| row.select(&link_selector).next())
        .collect();

    if anchors.is_empty() {
        anchors = document.select(&link_selector).collect();
    }

    anchors
        .into_iter()
        .filter_map(|link| {
            let href = link.value().attr("href").unwrap_or("").trim();
            if href.is_empty() {
                return None;
            }

            let name = link
                .text()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if name.is_empty() || matches!(name.as_str(), "." | "..") {
                return None;
            }

            let resolved = match base_url.join(href) {
                Ok(u) => u,
                Err(_) => return None,
            };

            if resolved.query().is_some() {
                return None;
            }

            if !state.is_within_base(&resolved) {
                return None;
            }

            if is_parent_directory(base_url, &resolved) {
                return None;
            }

            let class_list = link.value().attr("class").unwrap_or("");
            let is_file = class_list.split_whitespace().any(|c| c == "file")
                || (!href.ends_with('/')
                    && resolved
                        .path()
                        .split('/')
                        .last()
                        .map(|segment| segment.contains('.'))
                        .unwrap_or(false));

            Some(LinkEntry {
                resolved,
                display_name: name,
                is_file,
            })
        })
        .collect()
}

async fn download_file(
    state: Arc<DownloadState>,
    file_url: Url,
    original_name: String,
) -> Result<()> {
    if state.is_cancelled() {
        state.restore_pending(original_name.clone()).await;
        return Ok(());
    }

    state
        .emit(ProgressUpdate {
            stage: "downloading".to_string(),
            message: Some(format!("正在下载 {original_name}")),
            current_url: Some(file_url.to_string()),
            filename: Some(original_name.clone()),
            file_path: None,
            error: None,
            target_files: None,
            pending_files: None,
            downloaded_bytes: Some(0),
            total_bytes: None,
            visited_pages: 0,
            completed: 0,
            in_progress: 0,
            pending: 0,
            total: 0,
        })
        .await;

    let permit = state
        .semaphore
        .clone()
        .acquire_owned()
        .await
        .context("获取下载许可失败")?;

    if state.is_cancelled() {
        state.restore_pending(original_name.clone()).await;
        drop(permit);
        return Ok(());
    }

    let response = state
        .client
        .get(file_url.clone())
        .send()
        .await
        .with_context(|| format!("下载 {} 失败", file_url))?;

    let status = response.status();
    if !status.is_success() {
        drop(permit);
        anyhow::bail!("下载失败，HTTP 状态: {status}");
    }

    let total_bytes = response.content_length();
    if let Some(total) = total_bytes {
        state
            .emit(ProgressUpdate {
                stage: "downloading-progress".to_string(),
                message: None,
                current_url: Some(file_url.to_string()),
                filename: Some(original_name.clone()),
                file_path: None,
                error: None,
                target_files: None,
                pending_files: None,
                downloaded_bytes: Some(0),
                total_bytes: Some(total),
                visited_pages: 0,
                completed: 0,
                in_progress: 0,
                pending: 0,
                total: 0,
            })
            .await;
    }
    let target_path = state.build_file_path(&file_url)?;
    if let Some(parent) = target_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("创建目录 {:?} 失败", parent))?;
    }

    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&target_path)
        .await
        .with_context(|| format!("打开文件 {:?} 失败", target_path))?;

    let mut stream = response.bytes_stream();
    let mut downloaded: u64 = 0;
    let mut last_emit = Instant::now();
    let emit_interval = Duration::from_millis(400);
    let mut cancelled_midway = false;

    while let Some(chunk) = stream.next().await {
        if state.is_cancelled() {
            cancelled_midway = true;
            break;
        }

        let chunk = chunk.with_context(|| format!("读取 {} 内容失败", file_url))?;
        file.write_all(&chunk)
            .await
            .with_context(|| format!("写入文件 {:?} 失败", target_path))?;
        downloaded += chunk.len() as u64;

        if last_emit.elapsed() >= emit_interval || total_bytes.is_none() {
            state
                .emit(ProgressUpdate {
                    stage: "downloading-progress".to_string(),
                    message: None,
                    current_url: Some(file_url.to_string()),
                    filename: Some(original_name.clone()),
                    file_path: None,
                    error: None,
                    target_files: None,
                    pending_files: None,
                    downloaded_bytes: Some(downloaded),
                    total_bytes,
                    visited_pages: 0,
                    completed: 0,
                    in_progress: 0,
                    pending: 0,
                    total: 0,
                })
                .await;
            last_emit = Instant::now();
        }
    }

    if cancelled_midway || state.is_cancelled() {
        drop(permit);
        state.restore_pending(original_name.clone()).await;
        drop(file);
        let _ = tokio::fs::remove_file(&target_path).await;
        return Ok(());
    }

    file.flush()
        .await
        .with_context(|| format!("刷新文件 {:?} 失败", target_path))?;

    drop(permit);

    state
        .emit(ProgressUpdate {
            stage: "downloading-progress".to_string(),
            message: None,
            current_url: Some(file_url.to_string()),
            filename: Some(original_name.clone()),
            file_path: Some(target_path.to_string_lossy().to_string()),
            error: None,
            target_files: None,
            pending_files: None,
            downloaded_bytes: Some(downloaded),
            total_bytes,
            visited_pages: 0,
            completed: 0,
            in_progress: 0,
            pending: 0,
            total: 0,
        })
        .await;

    state.mark_download_success();

    state
        .emit(ProgressUpdate {
            stage: "downloaded".to_string(),
            message: Some(format!("已下载 {original_name}")),
            current_url: Some(file_url.to_string()),
            filename: Some(original_name.clone()),
            file_path: Some(target_path.to_string_lossy().to_string()),
            error: None,
            target_files: None,
            pending_files: None,
            downloaded_bytes: Some(downloaded),
            total_bytes,
            visited_pages: 0,
            completed: 0,
            in_progress: 0,
            pending: 0,
            total: 0,
        })
        .await;

    Ok(())
}

fn normalize_base_url(mut url: Url) -> Url {
    if !url.path().ends_with('/') {
        let mut path = url.path().to_string();
        path.push('/');
        url.set_path(&path);
    }
    url
}

fn normalize_directory_path(path: &str) -> String {
    if path.is_empty() || path == "/" {
        "/".to_string()
    } else if path.ends_with('/') {
        path.to_string()
    } else {
        format!("{path}/")
    }
}

fn is_parent_directory(current: &Url, candidate: &Url) -> bool {
    if current.scheme() != candidate.scheme() || current.host_str() != candidate.host_str() {
        return false;
    }

    let current_path = current.path();
    let trimmed = current_path.trim_end_matches('/');
    if trimmed.is_empty() {
        return false;
    }

    let parent_trimmed = match trimmed.rfind('/') {
        Some(idx) if idx > 0 => &trimmed[..idx],
        _ => "",
    };

    let parent_path = normalize_directory_path(parent_trimmed);
    let candidate_path = normalize_directory_path(candidate.path());
    candidate_path == parent_path
}

struct LinkEntry {
    resolved: Url,
    display_name: String,
    is_file: bool,
}
