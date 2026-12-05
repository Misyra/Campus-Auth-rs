//! 在 AppKit 主线程调用 CoreWLAN 与 Core Location。

use std::ffi::{c_char, c_int};

use dispatch2::DispatchQueue;
use tokio::sync::oneshot;

use super::detect::{WifiLocationAccess, WifiProbe};

unsafe extern "C" {
    fn campus_macos_wifi_probe(request_access: bool, buffer: *mut c_char, capacity: usize)
    -> c_int;
}

/// 请求与读取均投递到 AppKit 主线程，Web 服务不等待用户处理系统弹窗。
pub(super) async fn probe(request_access: bool) -> WifiProbe {
    let (sender, receiver) = oneshot::channel();
    DispatchQueue::main().exec_async(move || {
        if !sender.is_closed() {
            let _ = sender.send(probe_on_main(request_access));
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), receiver)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
}

fn probe_on_main(request_access: bool) -> WifiProbe {
    // SSID 的 UTF-8 表示与结尾空字符有独立的可写缓冲区。
    let mut buffer = [0u8; 128];
    // SAFETY: 主队列调用，传入的缓冲区在同步调用期间有效，且系统 API 接收实际容量。
    let result = unsafe {
        campus_macos_wifi_probe(request_access, buffer.as_mut_ptr().cast(), buffer.len())
    };
    let location_access = match result {
        2 => Some(WifiLocationAccess::Required),
        3 => Some(WifiLocationAccess::Requested),
        4 => Some(WifiLocationAccess::Denied),
        _ => None,
    };
    let ssid = (result == 1)
        .then(|| std::ffi::CStr::from_bytes_until_nul(&buffer).ok())
        .flatten()
        .and_then(|ssid| ssid.to_str().ok())
        .filter(|ssid| !ssid.is_empty())
        .map(str::to_owned);
    WifiProbe {
        ssid,
        location_access,
    }
}
