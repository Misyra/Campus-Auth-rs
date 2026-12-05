//! 实例互斥：文件锁
//!
//! 通过 `std::fs::File` 原生的 advisory lock 在 `config/.lock` 文件上获取排他锁，保证单实例运行。
//! 进程崩溃时 OS 自动释放文件锁（内核在进程退出时回收），无需 PID 文件清理逻辑。
//! （Rust 1.96 起 `File` 已内置 `try_lock`/`lock`/`unlock`；MSRV 1.85 期间通过 fs4 提供。）
//!
//! 实例信息（PID + 端口）写入 `config/.instance`，与锁文件分离，
//! 避免 Windows mandatory lock 导致外部进程无法读取。

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::time::Duration;

// MSRV 1.85 兼容：fs4::FileExt 为低版本 Rust 提供 try_lock；
// Rust 1.96+ 内置方法优先级更高，不会冲突。
#[allow(unused_imports)]
use fs4::FileExt;

/// 实例锁 RAII 句柄
///
/// 持有期间独占 `config/.lock` 排他锁；drop 时文件关闭、锁自动释放、清理实例信息文件。
pub struct InstanceLock {
    /// 锁文件句柄（drop 时关闭并释放锁）
    _file: std::fs::File,
    /// 锁文件路径（保留以便错误提示）
    _lock_path: PathBuf,
    /// 实例信息文件路径（PID + 端口，供外部 `query_instance` 查询）
    info_path: PathBuf,
}

/// 运行实例信息
#[derive(Debug, Clone)]
pub struct InstanceInfo {
    /// 进程 PID
    pub pid: u32,
    /// 监听端口
    pub port: u16,
    /// 进程是否存活
    pub running: bool,
    /// 运行时长（从实例信息文件修改时间推算）
    pub uptime: Option<Duration>,
}

impl InstanceLock {
    /// 尝试获取实例锁
    ///
    /// 成功返回 RAII 句柄；已被其他实例占用或无法创建锁文件时返回错误。
    pub fn try_acquire(base_path: &Path) -> anyhow::Result<Self> {
        let config_dir = crate::utils::paths::config_dir(base_path);
        std::fs::create_dir_all(&config_dir)?;
        let lock_path = crate::utils::paths::instance_lock_path(base_path);
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&lock_path)?;
        // MSRV 1.85 兼容：此处 try_lock() 由 fs4::FileExt trait 提供，
        // 而非 std::fs::File 内置方法（后者要求 Rust 1.96+）。
        #[allow(clippy::incompatible_msrv)]
        file.try_lock()
            .map_err(|e| anyhow::anyhow!("无法获取实例锁（可能已有实例在运行）: {e}"))?;
        // 清理可能残留的旧实例信息文件（路径经 `utils::paths` 统一）
        let info_path = crate::utils::paths::instance_info_path(base_path);
        let _ = std::fs::remove_file(&info_path);
        Ok(Self {
            _file: file,
            _lock_path: lock_path,
            info_path,
        })
    }

    /// 向实例信息文件记录当前实例的 PID 和监听端口
    ///
    /// 在绑定端口后调用，供外部 `query_instance` 查询。
    /// 信息写入独立的 `.instance` 文件（而非锁文件），避免 Windows mandatory lock 阻止外部读取。
    pub fn record_port(&self, port: u16) -> anyhow::Result<()> {
        let pid = std::process::id();
        let data = format!("{pid}\n{port}\n");
        // 原子写（tempfile + persist + fsync）：崩溃只可能留下旧完整内容或新完整内容，
        // 不会留半截文件导致 query_instance 解析失败
        crate::utils::atomic_write_bytes(&self.info_path, data.as_bytes())?;
        Ok(())
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        // 清理实例信息文件
        let _ = std::fs::remove_file(&self.info_path);
    }
}

/// 查询当前运行实例的信息
///
/// 读取 `config/.instance` 中的 PID 和端口，检查进程是否存活。
/// 未找到信息文件、格式异常或进程已退出时返回 `None`。
pub fn query_instance(base_path: &Path) -> Option<InstanceInfo> {
    let info_path = crate::utils::paths::instance_info_path(base_path);
    let content = std::fs::read_to_string(&info_path).ok()?;
    let mut lines = content.lines();
    let pid: u32 = lines.next()?.trim().parse().ok()?;
    let port: u16 = lines.next()?.trim().parse().ok()?;
    let running = is_process_alive(pid);
    // 用文件修改时间近似实例启动时间
    let uptime = if running {
        std::fs::metadata(&info_path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
    } else {
        None
    };
    Some(InstanceInfo {
        pid,
        port,
        running,
        uptime,
    })
}

/// 优雅停止运行实例
///
/// 通过 HTTP POST `/api/system/shutdown` 通知实例关闭，然后轮询等待进程退出（最多 30 秒）。
pub async fn stop_instance(base_path: &Path) -> anyhow::Result<()> {
    let info =
        query_instance(base_path).ok_or_else(|| anyhow::anyhow!("未找到运行中的实例信息"))?;

    if !info.running {
        // 进程已退出，清理残留信息文件即可
        let _ = std::fs::remove_file(base_path.join("config").join(".instance"));
        return Ok(());
    }

    if info.port == 0 {
        // 轻量模式无 Web 控制台可发关机请求；托盘指引只对有托盘的实例成立
        //（轻量 + 显式无托盘的组合里托盘不存在，P3-40），必须同时给出
        // 手动 kill 出口，否则指引是死路
        anyhow::bail!(
            "实例运行于轻量模式且 Web 控制台尚未启动，无法远程停止；\
             若有系统托盘请从托盘退出，否则请手动结束进程（PID {}）",
            info.pid
        );
    }

    // 发送关机请求（忽略 HTTP 错误，进程可能已开始关闭）。
    // 本地 API 已启用 token 鉴权，必须携带 config/.auth_token 中的 token
    let url = format!("http://127.0.0.1:{}/api/system/shutdown", info.port);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        // 纯回环请求：system-proxy 全局启用后显式禁代理，防异常代理配置劫持关机路径
        .no_proxy()
        .build()?;
    let mut req = client.post(&url);
    if let Some(token) = crate::web::auth::read_token_file(base_path) {
        req = req.header("X-Auth-Token", token);
    }
    if let Err(e) = req.send().await {
        // 进程可能已自行退出导致连接失败，属可容忍情况，debug 留痕即可
        tracing::debug!("停止请求发送失败（目标进程可能已退出）: {e}");
    }

    // 轮询等待进程退出；上限须覆盖优雅关闭的最坏预算（P3-12）：
    // 托盘 3s + scheduler 5s + engine 5s + bridge 8s + axum 5s ≈ 26s，
    // 与 shutdown 侧 spawn_exit_watchdog 统一取 30s——轮询上限低于该值
    // 会在 Windows 慢场景把仍在正常关闭中的实例误报成「停止失败」。
    // unix 附加"监听端口已关闭"判据：若父进程未回收子进程，已退出的实例
    // 会以僵尸形态存在，kill(pid,0) 仍返回成功——此时端口关闭才是可靠的
    // 停止信号（shutdown POST 已送达，Axum 关闭即代表实例已停止）。
    for _ in 0..300 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if !is_process_alive(info.pid) {
            return Ok(());
        }
        if std::net::TcpStream::connect(("127.0.0.1", info.port)).is_err() {
            return Ok(());
        }
    }

    anyhow::bail!("等待进程退出超时（30 秒）")
}

/// 校验 PID 是否为本程序实例（防 PID 复用误杀）
///
/// 比对目标进程可执行文件名是否含 `campus-auth`；取不到路径时保守返回 false。
/// 同时接受下划线拼写 `campus_auth`：部署产物为连字符，而 cargo 测试二进制为
/// `campus_auth-<hash>`，两者都是本程序，不应因文件名分隔符差异而漏识别。
pub fn is_own_process(pid: u32) -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, MAX_PATH};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        };
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut len = MAX_PATH;
            let mut buf = [0u16; 260];
            let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len);
            CloseHandle(handle);
            if ok == 0 {
                return false;
            }
            let path = String::from_utf16_lossy(&buf[..len as usize]);
            is_campus_auth_executable(Path::new(&path))
        }
    }
    #[cfg(target_os = "macos")]
    {
        // macOS 无 /proc：用 libproc.h 的 proc_pidpath（extern "C" 直接声明，无需新依赖）
        // 取目标 PID 的可执行路径。缓冲区取 PROC_PIDPATHINFO_MAXSIZE = 4 * 1024。
        let mut buf = [0u8; 4096];
        // SAFETY: 缓冲区指针与容量如实传入；proc_pidpath 只在缓冲区内写入并返回实际长度
        let len = unsafe {
            proc_pidpath(
                pid as libc::pid_t,
                buf.as_mut_ptr().cast::<libc::c_void>(),
                buf.len() as libc::c_uint,
            )
        };
        // 取不到路径（进程已退出/无权限）按「非本进程」保守处理：误判 false 只会
        // 跳过 kill、清理残留后重新抢锁（代价小）；误判 true 则会杀掉疑似 PID 复用的
        // 无辜进程（不可接受），所以失败方向必须选 false。
        if len <= 0 {
            return false;
        }
        let path = String::from_utf8_lossy(&buf[..len as usize]);
        // 本 cfg 块即函数末尾分支：块尾表达式就是返回值，不存在会误落入的尾部 false
        is_campus_auth_executable(Path::new(path.as_ref()))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        // /proc/<pid>/exe 读不到（已退出/无权限）即视为非本程序
        if let Ok(link) = std::fs::read_link(format!("/proc/{pid}/exe")) {
            // 必须显式 return：漏写会静默落到末尾的 false，unix 上 --force 永远杀不掉旧实例
            return is_campus_auth_executable(&link);
        }
        // 未知平台无 /proc：退化为保守拒绝（由调用方清理残留文件后抢锁）
        false
    }
}

// 目录名也可能含有程序名（例如项目或便携包目录），只允许可执行文件名参与匹配。
fn is_campus_auth_executable(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        let name = name.to_string_lossy().to_ascii_lowercase();
        name.contains("campus-auth") || name.contains("campus_auth")
    })
}

// 目标 PID 的可执行文件路径（macOS libproc，返回路径长度，失败返回 0）
#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn proc_pidpath(
        pid: libc::pid_t,
        buffer: *mut libc::c_void,
        buffersize: libc::c_uint,
    ) -> libc::c_int;
}

/// 强制杀死指定 PID 的进程
///
/// - Windows: `TerminateProcess`
/// - unix: `kill(pid, SIGKILL)`（SIGKILL 不可被捕获或忽略，进程必然终止；
///   进程已退出时返回 ESRCH，静默忽略）
pub fn force_kill(pid: u32) {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_TERMINATE, TerminateProcess,
        };
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !handle.is_null() {
                TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        // SIGKILL 直接由内核终止目标；失败（进程已退出 / 无权限）不影响
        // 调用方随后的抢锁重试逻辑
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }
}

/// 检查指定 PID 的进程是否存活
///
/// **已知局限**：PID 复用（PID reuse）可能导致误判——若原进程已退出且其 PID 被新进程占用，
/// 本函数仍会返回 `true`。此为 OS 级限制，所有基于 PID 的探测均无法完全避免。
/// 本模块以文件锁（`InstanceLock`）作为主要互斥机制，PID 检查仅用于辅助状态查询，
/// 因此 PID 复用场景的实际影响有限。
#[cfg(target_os = "windows")]
pub fn is_process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        // 仅凭 OpenProcess 成功不足以判定存活：父进程持有未关闭的子进程句柄时
        // （如更新助手、测试框架），已退出的进程对象仍可被打开。必须再查退出码——
        // 进程终止后退出码固化为实际值，不再是 STILL_ACTIVE(259)。
        let mut exit_code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut exit_code);
        CloseHandle(handle);
        if ok == 0 {
            return false;
        }
        exit_code == 259 // STILL_ACTIVE
    }
}

/// 检查指定 PID 的进程是否存活（非 Windows：`kill(pid, 0)` 探测）
///
/// `kill(pid, 0)` 不发送信号，仅检查进程是否存在且有权访问。
/// 返回 0 表示进程存活；返回 -1 且 errno 为 EPERM 表示进程存在但无权限
/// （如 root 下查询其他用户进程），同样视为存活。
///
/// **已知局限**：PID 复用（PID reuse）可能导致误判。本模块以文件锁为主要互斥机制，
/// PID 检查仅用于辅助状态查询，实际影响有限。
#[cfg(not(target_os = "windows"))]
pub fn is_process_alive(pid: u32) -> bool {
    // kill(pid, 0): 信号 0 仅做存在性检查，不实际发送信号
    // 返回 0 = 进程存在且有权限；EPERM = 进程存在但无权限，也视为"存活"
    if unsafe { libc::kill(pid as libc::pid_t, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 端口记录→查询往返：当前进程存活，端口与运行时长可观测
    #[test]
    fn test_record_port_query_roundtrip() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let lock = InstanceLock::try_acquire(dir.path()).expect("首次加锁");
        lock.record_port(54321).expect("记录端口");
        let info = query_instance(dir.path()).expect("应查到实例信息");
        assert_eq!(info.port, 54321);
        assert_eq!(info.pid, std::process::id());
        assert!(info.running);
        assert!(info.uptime.is_some());
    }

    /// 缺失/损坏的实例信息视为无实例（崩溃残留不误报）
    #[test]
    fn test_query_instance_missing_and_malformed_is_none() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        assert!(query_instance(dir.path()).is_none());
        let info_path = crate::utils::paths::instance_info_path(dir.path());
        std::fs::create_dir_all(info_path.parent().expect("父目录")).expect("建目录");
        std::fs::write(&info_path, "not-a-pid\nno-port\n").expect("写坏文件");
        assert!(query_instance(dir.path()).is_none());
    }

    /// Drop 清理实例信息文件：锁释放后查询即无实例
    #[test]
    fn test_drop_cleans_instance_info() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        {
            let lock = InstanceLock::try_acquire(dir.path()).expect("加锁");
            lock.record_port(54322).expect("记录端口");
            assert!(query_instance(dir.path()).is_some());
        }
        assert!(query_instance(dir.path()).is_none());
    }

    /// record_port 走原子写：persist 后 config 目录不留 `.tmp_` 临时残留
    #[test]
    fn test_record_port_leaves_no_temp_files() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let lock = InstanceLock::try_acquire(dir.path()).expect("加锁");
        lock.record_port(54323).expect("记录端口");
        let config_dir = crate::utils::paths::config_dir(dir.path());
        let leftovers: Vec<_> = std::fs::read_dir(&config_dir)
            .expect("读 config 目录")
            .map(|e| e.expect("目录项"))
            .filter(|e| e.file_name().to_string_lossy().starts_with(".tmp_"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "record_port 后不应残留临时文件: {leftovers:?}"
        );
    }

    /// P3-40：轻量模式（端口未监听）下 `--stop` 无法远程停止，错误指引必须
    /// 同时给出手动 kill 出口——「轻量 + 显式无托盘」组合里托盘指引是死路
    #[tokio::test]
    async fn stop_instance_lightweight_without_console_reports_kill_exit() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let info_path = crate::utils::paths::instance_info_path(dir.path());
        std::fs::create_dir_all(info_path.parent().expect("父目录")).unwrap();
        // 自身 PID + 端口 0：query_instance 判定存活、无端口可发关机请求
        std::fs::write(&info_path, format!("{}\n0\n", std::process::id())).unwrap();
        let err = stop_instance(dir.path())
            .await
            .expect_err("轻量模式必须无法远程停止");
        let message = format!("{err:#}");
        assert!(message.contains("轻量模式"), "{message}");
        // kill 出口指引：须含手动结束提示与实例 PID
        assert!(message.contains("手动结束进程"), "{message}");
        assert!(
            message.contains(&std::process::id().to_string()),
            "指引须带实例 PID: {message}"
        );
    }

    /// 自身 PID 必须识别为本程序进程
    ///
    /// macOS 走 proc_pidpath、Linux 走 /proc/exe；cargo 测试二进制名为
    /// `campus_auth-<hash>`，依赖实现里的下划线归一才能命中。
    #[cfg(unix)]
    #[test]
    fn test_is_own_process_self_pid() {
        assert!(is_own_process(std::process::id()));
    }

    #[test]
    fn process_match_uses_only_the_executable_name() {
        assert!(!is_campus_auth_executable(
            &Path::new("Campus-Auth-rs").join("sleep")
        ));
        assert!(is_campus_auth_executable(Path::new("Campus-Auth.exe")));
        assert!(is_campus_auth_executable(Path::new("campus_auth-hash")));
    }

    /// 异名子进程不得误判为本程序进程
    #[cfg(unix)]
    #[test]
    fn test_is_own_process_foreign_child_is_false() {
        use std::io::BufRead as _;
        use std::process::{Command, Stdio};

        let mut child = Command::new("/bin/sh")
            .args(["-c", "printf 'ready\\n'; read -r done"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("启动 /bin/sh");
        // 等待子进程发出就绪标志，避免在 exec 尚未完成时读到父进程的可执行路径。
        let mut output = std::io::BufReader::new(child.stdout.take().expect("子进程标准输出"));
        let mut ready = String::new();
        output.read_line(&mut ready).expect("读取就绪标志");
        let is_own = is_own_process(child.id());
        drop(child.stdin.take());
        child.wait().expect("回收 sh 子进程");
        assert_eq!(ready.trim_end(), "ready");
        assert!(!is_own, "/bin/sh 不应被识别为本程序");
    }

    /// 已退出并被回收的 PID 取不到路径，按保守方向返回 false
    #[cfg(unix)]
    #[test]
    fn test_is_own_process_dead_pid_is_false() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("5")
            .spawn()
            .expect("spawn /bin/sleep");
        let pid = child.id();
        child.kill().expect("终止 sleep 子进程");
        child.wait().expect("回收 sleep 子进程");
        assert!(!is_own_process(pid), "已回收的 PID 不应被识别为本程序");
    }
}
