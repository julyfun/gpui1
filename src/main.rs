mod discovery_manager;

use discovery_manager::{DiscoveredApp, DiscoveryManager, DiscoverySnapshot};
use gpui::{
    App, Application, Bounds, ClickEvent, Context, Entity, EventEmitter, SharedString, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

struct RepoReady {
    repo_path: PathBuf,
}

struct DiscoveryChanged;
struct CounterIncremented {
    delta: u64,
}

struct LeftPanel {
    status_text: String,
    discovery: DiscoveryManager,
}

impl EventEmitter<RepoReady> for LeftPanel {}
impl EventEmitter<DiscoveryChanged> for LeftPanel {}
impl EventEmitter<CounterIncremented> for LeftPanel {}

impl LeftPanel {
    fn new(discovery: DiscoveryManager) -> Self {
        Self {
            status_text: "点击按钮下载仓库".to_string(),
            discovery,
        }
    }

    fn on_download_click(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.status_text = "下载中...".to_string();
        cx.notify();

        let clone_task = cx.background_spawn(async move { clone_repo_to_tmp() });
        cx.spawn(async move |this, cx| {
            let result = clone_task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(repo_path) => {
                        this.status_text = format!("下载完成: {}", repo_path.display());
                        cx.emit(RepoReady { repo_path });
                    }
                    Err(err) => {
                        this.status_text = format!("下载失败: {err}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn on_toggle_discovery(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.discovery.snapshot();
        self.discovery.set_enabled(!snapshot.enabled);
        cx.emit(DiscoveryChanged);
        cx.notify();
    }

    fn on_port_decrease(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.discovery.snapshot();
        if snapshot.port > 1024 {
            self.discovery.set_port(snapshot.port - 1);
            cx.emit(DiscoveryChanged);
            cx.notify();
        }
    }

    fn on_port_increase(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.discovery.snapshot();
        if snapshot.port < u16::MAX {
            self.discovery.set_port(snapshot.port + 1);
            cx.emit(DiscoveryChanged);
            cx.notify();
        }
    }

    fn on_increment_click(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.emit(CounterIncremented { delta: 1 });
        self.status_text = "本地 +1，正在同步同伴...".to_string();
        cx.notify();

        let manager = self.discovery.clone();
        let task = cx.background_spawn(async move {
            manager.refresh_peers();
            let sent = manager.broadcast_increment_to_peers(1)?;
            Ok::<usize, String>(sent)
        });

        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(sent) => {
                        this.status_text = format!("本地 +1，已同步 {sent} 个同伴");
                    }
                    Err(err) => {
                        this.status_text = format!("本地 +1，同步失败: {err}");
                    }
                }
                cx.emit(DiscoveryChanged);
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for LeftPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let discovery = self.discovery.snapshot();
        let discovery_label = if discovery.enabled {
            "关闭网络发现"
        } else {
            "开启网络发现"
        };

        div()
            .flex()
            .flex_col()
            .gap_4()
            .w_1_2()
            .p_4()
            .border_r_1()
            .border_color(rgb(0xe2e8f0))
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("左侧视图"),
            )
            .child(
                div()
                    .border_1()
                    .border_color(rgb(0x000000))
                    .rounded_md()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("网络模块"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .id(SharedString::from("toggle-discovery"))
                                    .px_3()
                                    .py_2()
                                    .bg(rgb(0x2563eb))
                                    .text_color(gpui::white())
                                    .rounded_md()
                                    .cursor_pointer()
                                    .child(discovery_label)
                                    .on_click(cx.listener(Self::on_toggle_discovery)),
                            )
                            .child(format!(
                                "状态: {}",
                                if discovery.enabled {
                                    "已开启"
                                } else {
                                    "已关闭"
                                }
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .id(SharedString::from("port-minus"))
                                    .px_3()
                                    .py_2()
                                    .bg(rgb(0x2563eb))
                                    .text_color(gpui::white())
                                    .rounded_md()
                                    .cursor_pointer()
                                    .child("-1")
                                    .on_click(cx.listener(Self::on_port_decrease)),
                            )
                            .child(
                                div()
                                    .id(SharedString::from("port-plus"))
                                    .px_3()
                                    .py_2()
                                    .bg(rgb(0x2563eb))
                                    .text_color(gpui::white())
                                    .rounded_md()
                                    .cursor_pointer()
                                    .child("+1")
                                    .on_click(cx.listener(Self::on_port_increase)),
                            )
                            .child(format!("发现端口: {}", discovery.port)),
                    )
                    .child(
                        div()
                            .id(SharedString::from("counter-inc-btn"))
                            .px_3()
                            .py_2()
                            .bg(rgb(0x0ea5e9))
                            .text_color(gpui::white())
                            .rounded_md()
                            .cursor_pointer()
                            .child("+1 并同步同伴")
                            .on_click(cx.listener(Self::on_increment_click)),
                    ),
            )
            .child(
                div()
                    .border_1()
                    .border_color(rgb(0x000000))
                    .rounded_md()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("其他模块"),
                    )
                    .child(
                        div()
                            .id(SharedString::from("download-btn"))
                            .px_3()
                            .py_2()
                            .bg(rgb(0x2563eb))
                            .text_color(gpui::white())
                            .rounded_md()
                            .cursor_pointer()
                            .child("下载 jst.fish")
                            .on_click(cx.listener(Self::on_download_click)),
                    )
                    .child(self.status_text.clone()),
            )
    }
}

struct RightPanel {
    repo_path: Option<PathBuf>,
    git_status_output: String,
    folder_size_text: String,
    discovery: DiscoveryManager,
    discovery_snapshot: DiscoverySnapshot,
    discovery_status: String,
    counter: u64,
}

impl RightPanel {
    fn new(discovery: DiscoveryManager) -> Self {
        let snapshot = discovery.snapshot();
        Self {
            repo_path: None,
            git_status_output: "等待左侧下载完成...".to_string(),
            folder_size_text: "-".to_string(),
            discovery,
            discovery_snapshot: snapshot,
            discovery_status: "未扫描".to_string(),
            counter: 0,
        }
    }

    fn sync_discovery_snapshot(&mut self, cx: &mut Context<Self>) {
        self.discovery_snapshot = self.discovery.snapshot();
        cx.notify();
    }

    fn on_refresh_discovery(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.discovery_status = "扫描中...".to_string();
        cx.notify();

        let manager = self.discovery.clone();
        let task = cx.background_spawn(async move {
            manager.refresh_peers();
            manager.snapshot()
        });

        cx.spawn(async move |this, cx| {
            let snapshot = task.await;
            let _ = this.update(cx, |this, cx| {
                this.discovery_snapshot = snapshot.clone();
                this.discovery_status = if let Some(err) = snapshot.last_error {
                    format!("扫描完成（部分错误）: {err}")
                } else {
                    "扫描完成".to_string()
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn load_repo_info(&mut self, repo_path: PathBuf, cx: &mut Context<Self>) {
        self.repo_path = Some(repo_path.clone());
        self.git_status_output = "加载 git status 中...".to_string();
        self.folder_size_text = "计算中...".to_string();
        cx.notify();

        let task = cx.background_spawn(async move {
            let git_status_output = read_git_status(&repo_path)
                .unwrap_or_else(|err| format!("获取 git status 失败: {err}"));
            let folder_size_text = compute_dir_size(&repo_path)
                .map(format_bytes)
                .unwrap_or_else(|err| format!("获取目录大小失败: {err}"));
            (repo_path, git_status_output, folder_size_text)
        });

        cx.spawn(async move |this, cx| {
            let (repo_path, git_status_output, folder_size_text) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.repo_path = Some(repo_path);
                this.git_status_output = git_status_output;
                this.folder_size_text = folder_size_text;
                cx.notify();
            });
        })
        .detach();
    }

    fn add_counter(&mut self, delta: u64, cx: &mut Context<Self>) {
        self.counter = self.counter.saturating_add(delta);
        cx.notify();
    }

    fn start_remote_increment_listener(&mut self, cx: &mut Context<Self>) {
        let receiver = Arc::new(Mutex::new(self.discovery.subscribe_remote_increments()));
        cx.spawn(async move |this, cx| {
            loop {
                let receiver = receiver.clone();
                let maybe_delta = cx
                    .background_spawn(async move {
                        let guard = receiver.lock().expect("remote increment receiver poisoned");
                        guard.recv().ok()
                    })
                    .await;

                let Some(delta) = maybe_delta else {
                    break;
                };
                if delta == 0 {
                    continue;
                }
                let updated = this.update(cx, |this, cx| {
                    this.counter = this.counter.saturating_add(delta);
                    this.discovery_status = format!("收到同伴同步 +{delta}");
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }
}

impl Render for RightPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let path_text = self
            .repo_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "-".to_string());

        let peers = if self.discovery_snapshot.peers.is_empty() {
            vec!["(未发现其他实例)".to_string()]
        } else {
            self.discovery_snapshot
                .peers
                .iter()
                .map(format_peer)
                .collect::<Vec<_>>()
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_1_2()
            .p_4()
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("右侧视图"),
            )
            .child(
                div()
                    .border_1()
                    .border_color(rgb(0x000000))
                    .rounded_md()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("其他模块"),
                    )
                    .child(format!("计数: {}", self.counter))
                    .child(format!("仓库路径: {path_text}"))
                    .child(format!("文件夹大小: {}", self.folder_size_text))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("git status 全文:"),
                    )
                    .child(
                        div()
                            .bg(rgb(0xf1f5f9))
                            .p_3()
                            .rounded_md()
                            .child(self.git_status_output.clone()),
                    ),
            )
            .child(
                div()
                    .border_1()
                    .border_color(rgb(0x000000))
                    .rounded_md()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("网络模块"),
                    )
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("网络发现:"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .id(SharedString::from("refresh-discovery"))
                                    .px_3()
                                    .py_2()
                                    .bg(rgb(0x2563eb))
                                    .text_color(gpui::white())
                                    .rounded_md()
                                    .cursor_pointer()
                                    .child("刷新发现列表")
                                    .on_click(cx.listener(Self::on_refresh_discovery)),
                            )
                            .child(format!(
                                "开关: {} / 端口: {}",
                                if self.discovery_snapshot.enabled {
                                    "开启"
                                } else {
                                    "关闭"
                                },
                                self.discovery_snapshot.port
                            )),
                    )
                    .child(self.discovery_status.clone())
                    .child(format!(
                        "发现实例数: {}",
                        self.discovery_snapshot.peers.len()
                    ))
                    .child(div().flex().flex_col().gap_1().children(peers)),
            )
    }
}

struct MainView {
    left: Entity<LeftPanel>,
    right: Entity<RightPanel>,
}

impl MainView {
    fn new(cx: &mut Context<Self>) -> Self {
        let discovery = DiscoveryManager::new("com.julyfun.gpui1", 18090);
        let left = cx.new(|_cx| LeftPanel::new(discovery.clone()));
        let right = cx.new(|_cx| RightPanel::new(discovery.clone()));

        cx.subscribe(&left, |this, _left, event: &RepoReady, cx| {
            this.right.update(cx, |right, cx| {
                right.load_repo_info(event.repo_path.clone(), cx)
            });
            cx.notify();
        })
        .detach();

        cx.subscribe(&left, |this, _left, _event: &DiscoveryChanged, cx| {
            this.right
                .update(cx, |right, cx| right.sync_discovery_snapshot(cx));
            cx.notify();
        })
        .detach();

        cx.subscribe(&left, |this, _left, event: &CounterIncremented, cx| {
            this.right
                .update(cx, |right, cx| right.add_counter(event.delta, cx));
            cx.notify();
        })
        .detach();

        right.update(cx, |right, cx| right.start_remote_increment_listener(cx));

        Self { left, right }
    }
}

impl Render for MainView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .size_full()
            .bg(rgb(0xf8fafc))
            .text_color(rgb(0x0f172a))
            .child(self.left.clone())
            .child(self.right.clone())
    }
}

fn format_peer(peer: &DiscoveredApp) -> String {
    format!("{}:{}  ({})", peer.host, peer.port, peer.instance_id)
}

fn clone_repo_to_tmp() -> Result<PathBuf, String> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| err.to_string())?
        .as_secs();

    let repo_path = env::temp_dir().join(format!("jst.fish-{timestamp}"));

    let output = Command::new("git")
        .arg("clone")
        .arg("git@github.com:julyfun/jst.fish")
        .arg(&repo_path)
        .output()
        .map_err(|err| format!("执行 git clone 失败: {err}"))?;

    if output.status.success() {
        Ok(repo_path)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        Err(if detail.is_empty() {
            "git clone 返回非 0 状态码".to_string()
        } else {
            detail
        })
    }
}

fn read_git_status(repo_path: &Path) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .arg("status")
        .output()
        .map_err(|err| format!("执行 git status 失败: {err}"))?;

    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if stderr.is_empty() {
            "git status 返回非 0 状态码".to_string()
        } else {
            stderr
        })
    }
}

fn compute_dir_size(path: &Path) -> std::io::Result<u64> {
    let metadata = fs::symlink_metadata(path)?;

    if metadata.is_file() {
        return Ok(metadata.len());
    }

    if metadata.file_type().is_symlink() {
        return Ok(0);
    }

    let mut total = 0u64;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        total += compute_dir_size(&entry.path())?;
    }

    Ok(total)
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

    let mut size = bytes as f64;
    let mut unit = 0usize;

    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }

    format!("{size:.2} {}", UNITS[unit])
}

fn main() {
    Application::new().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(980.), px(680.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(MainView::new),
        )
        .unwrap();
    });
}
