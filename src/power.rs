//! A process-owned request; saved Windows power-plan timeouts are never changed.
use std::time::{Duration, Instant};
use windows::{
    core::PWSTR,
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::{
            Power::{
                PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired,
                PowerRequestSystemRequired, PowerSetRequest,
            },
            Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0},
        },
    },
};

struct PowerRequest(HANDLE);
impl PowerRequest {
    fn acquire() -> Result<Self, String> {
        let mut reason: Vec<u16> = "RelayPlayer: PS5 remote play"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let context = REASON_CONTEXT {
            Version: 0, // POWER_REQUEST_CONTEXT_VERSION (Windows SDK).
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: PWSTR(reason.as_mut_ptr()),
            },
        };
        // The API copies the reason during creation. Own the handle immediately,
        // so a partial acquisition also clears requests and closes the handle.
        let request = Self(unsafe { PowerCreateRequest(&context) }.map_err(|e| e.to_string())?);
        unsafe {
            PowerSetRequest(request.0, PowerRequestSystemRequired).map_err(|e| e.to_string())?;
            PowerSetRequest(request.0, PowerRequestDisplayRequired).map_err(|e| e.to_string())?;
        }
        Ok(request)
    }
}
impl Drop for PowerRequest {
    fn drop(&mut self) {
        unsafe {
            let _ = PowerClearRequest(self.0, PowerRequestDisplayRequired);
            let _ = PowerClearRequest(self.0, PowerRequestSystemRequired);
            // Closing the last handle also removes any remaining requests.
            // Windows closes process-owned handles on abnormal termination.
            let _ = CloseHandle(self.0);
        }
    }
}

#[derive(Default)]
pub struct DisplayAwake {
    request: Option<PowerRequest>,
    retry_at: Option<Instant>,
    error: Option<String>,
}
impl DisplayAwake {
    pub fn sync(&mut self, required: bool) {
        self.sync_with(required, Instant::now(), PowerRequest::acquire);
    }
    fn sync_with(
        &mut self,
        required: bool,
        now: Instant,
        acquire: impl FnOnce() -> Result<PowerRequest, String>,
    ) {
        if !required {
            self.release();
        } else if self.request.is_none() && self.retry_at.is_none_or(|t| now >= t) {
            match acquire() {
                Ok(request) => {
                    self.request = Some(request);
                    self.error = None;
                    self.retry_at = None;
                }
                Err(error) => {
                    self.error = Some(error);
                    self.retry_at = Some(now + Duration::from_secs(3));
                }
            }
        }
    }
    pub fn release(&mut self) {
        self.request = None;
        self.retry_at = None;
        self.error = None;
    }
    pub fn status(&self) -> String {
        if self.request.is_some() {
            "屏幕保持唤醒 · 断开后恢复".into()
        } else if let Some(error) = &self.error {
            format!("屏幕唤醒请求失败，将自动重试：{error}")
        } else {
            "屏幕休眠 · 跟随系统设置".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::GetHandleInformation;

    #[test]
    fn windows_request_is_held_once_and_closed_on_disconnect_and_drop() {
        let mut guard = DisplayAwake::default();
        guard.sync(true);
        assert!(guard.error.is_none(), "{:?}", guard.error);
        let handle = guard.request.as_ref().expect("real Windows request").0;
        let mut flags = 0;
        assert!(unsafe { GetHandleInformation(handle, &mut flags) }.is_ok());
        for _ in 0..10 {
            guard.sync_with(true, Instant::now(), || panic!("duplicate power request"));
        }
        guard.sync(false);
        assert!(guard.request.is_none());
        assert!(unsafe { GetHandleInformation(handle, &mut flags) }.is_err());
        guard.sync(true);
        let handle = guard.request.as_ref().unwrap().0;
        drop(guard);
        assert!(unsafe { GetHandleInformation(handle, &mut flags) }.is_err());
    }

    #[test]
    fn failed_request_retries_and_disconnect_resets_retry() {
        let mut guard = DisplayAwake::default();
        let now = Instant::now();
        guard.sync_with(true, now, || Err("fixture failure".into()));
        assert!(guard.request.is_none());
        assert!(guard.status().contains("fixture failure"));
        guard.sync_with(true, now + Duration::from_secs(1), || {
            panic!("retry too early")
        });
        guard.sync_with(true, now + Duration::from_secs(3), PowerRequest::acquire);
        assert!(guard.request.is_some());
        assert!(guard.error.is_none());
        guard.release();
        guard.sync_with(true, now, || Err("fixture failure".into()));
        guard.sync(false);
        assert!(guard.error.is_none());
        guard.sync_with(true, now, PowerRequest::acquire);
        assert!(guard.request.is_some());
    }
}
