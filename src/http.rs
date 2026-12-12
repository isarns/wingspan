//! HTTPS for the updater through WinHTTP, worker thread only; no cookies or cache, only a user agent sent.

use std::ffi::c_void;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Networking::WinHttp::{
    ERROR_WINHTTP_TIMEOUT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_DISABLE_COOKIES,
    WINHTTP_FLAG_REFRESH, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_OPTION_RECEIVE_TIMEOUT, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_FLAG_NUMBER64, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts,
};
use windows::core::{HRESULT, HSTRING, PCWSTR, w};

use crate::update::{
    MAX_REDIRECTS, Refusal, Url, VERSION, network_error_text, redirect_allowed, redirect_host,
};

/// For the name lookup, then for the connect, each.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// One whole call ([`get_location`] or [`download`]), redirects included.
pub const TOTAL_TIMEOUT: Duration = Duration::from_secs(60);

/// In UTF-16 units; GitHub's signed download addresses are under 1000.
const LOCATION_MAX: usize = 8192;

fn is_redirect(status: u32) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// On its own thread: WinHTTP's timeouts bound each step, not the call, and no other thread can stop it.
fn within<T: Send + 'static>(call: impl FnOnce(Instant) -> T + Send + 'static) -> Option<T> {
    let deadline = Instant::now() + TOTAL_TIMEOUT;
    let (sent, received) = mpsc::channel();
    thread::Builder::new()
        .name("https".to_owned())
        .spawn(move || {
            let _ = sent.send(call(deadline));
        })
        .ok()?;
    received
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()
}

/// WinHTTP does not follow the redirect; `None` on 404 (GitHub's answer for a hidden repository).
pub fn get_location(url: &str) -> Result<Option<String>, String> {
    let url = Url::parse(url).ok_or_else(|| format!("not an address wingspan fetches: {url:?}"))?;
    within(move |deadline| location_of(&url, deadline))
        .unwrap_or_else(|| Err(network_error_text(12002).unwrap_or("timed out").to_owned()))
}

/// [`get_location`], until `deadline`.
fn location_of(url: &Url, deadline: Instant) -> Result<Option<String>, String> {
    let response = Response::get(url, deadline)?;
    match response.status {
        status if is_redirect(status) => response.location().map(Some),
        404 => Ok(None),
        status => Err(format!("HTTP {status}")),
    }
}

/// Each redirect is checked against `update::redirect_allowed`; a body too large or cut short is refused.
pub fn download(url: &str, max_bytes: usize) -> Result<Vec<u8>, Refusal> {
    let first = Url::parse(url)
        .ok_or_else(|| Refusal::Network(format!("not an address wingspan fetches: {url:?}")))?;
    within(move |deadline| body_of(first, max_bytes, deadline)).unwrap_or_else(|| {
        Err(Refusal::Network(
            network_error_text(12002).unwrap_or("timed out").to_owned(),
        ))
    })
}

/// [`download`], from `first`, until `deadline`.
fn body_of(first: Url, max_bytes: usize, deadline: Instant) -> Result<Vec<u8>, Refusal> {
    let mut at = first.clone();
    let mut redirects = 0;
    loop {
        let response = Response::get(&at, deadline).map_err(Refusal::Network)?;
        match response.status {
            200 => return response.body(max_bytes, deadline),
            status if is_redirect(status) => {
                let location = response.location().map_err(Refusal::Network)?;
                if redirects == MAX_REDIRECTS {
                    return Err(Refusal::TooManyRedirects);
                }
                at = Url::parse(&location)
                    .filter(|next| redirect_allowed(&first, next))
                    .ok_or_else(|| Refusal::Redirect(redirect_host(&location)))?;
                redirects += 1;
            }
            status => return Err(Refusal::Network(format!("HTTP {status}"))),
        }
    }
}

/// WinHTTP's errors in words: Windows has no text for them outside winhttp.dll.
fn failed(what: &str, e: &windows::core::Error) -> String {
    let code = e.code().0 as u32;
    let win32 = (code & 0xFFFF_0000 == 0x8007_0000).then_some(code & 0xFFFF);
    match win32.and_then(network_error_text) {
        Some(text) => text.to_owned(),
        None => format!("{what}: {e}"),
    }
}

/// One WinHTTP handle, closed when dropped.
struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a handle WinHTTP gave out, closed once.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

impl Handle {
    /// `handle`, or why the call that should have made it did not.
    fn made(handle: *mut c_void, what: &str) -> Result<Handle, String> {
        if handle.is_null() {
            Err(format!("{what}: {}", windows::core::Error::from_win32()))
        } else {
            Ok(Handle(handle))
        }
    }
}

/// Milliseconds left until `deadline` (at least 1); an error once it has passed.
fn left_ms(deadline: Instant) -> Result<u32, String> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err("timed out".to_owned());
    }
    Ok(u32::try_from(left.as_millis()).unwrap_or(u32::MAX).max(1))
}

/// Status and headers arrived, body still to read; fields drop in order: request, connection, session.
struct Response {
    request: Handle,
    _connection: Handle,
    _session: Handle,
    status: u32,
}

impl Response {
    /// Each step's timeout is at most what is left until `deadline`.
    fn get(url: &Url, deadline: Instant) -> Result<Response, String> {
        let agent = HSTRING::from(format!("wingspan/{VERSION}"));
        let left = left_ms(deadline)?;
        let connect =
            i32::try_from(left.min(CONNECT_TIMEOUT.as_millis() as u32)).unwrap_or(i32::MAX);
        let send = i32::try_from(left).unwrap_or(i32::MAX);
        // SAFETY: plain calls on handles made here, which outlive them; every buffer outlives its call.
        unsafe {
            let session = Handle::made(
                WinHttpOpen(
                    &agent,
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                ),
                "WinHttpOpen",
            )?;
            WinHttpSetTimeouts(session.0, connect, connect, send, send)
                .map_err(|e| format!("timeouts: {e}"))?;
            let never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
            WinHttpSetOption(
                Some(session.0.cast_const()),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&never),
            )
            .map_err(|e| format!("redirect policy: {e}"))?;
            let connection = Handle::made(
                WinHttpConnect(session.0, &HSTRING::from(url.host.as_str()), url.port, 0),
                "WinHttpConnect",
            )?;
            let secure = if url.secure {
                WINHTTP_FLAG_SECURE
            } else {
                WINHTTP_OPEN_REQUEST_FLAGS(0)
            };
            let request = Handle::made(
                WinHttpOpenRequest(
                    connection.0,
                    w!("GET"),
                    &HSTRING::from(url.path.as_str()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    secure | WINHTTP_FLAG_REFRESH,
                ),
                "WinHttpOpenRequest",
            )?;
            let no_cookies = WINHTTP_DISABLE_COOKIES.to_ne_bytes();
            WinHttpSetOption(
                Some(request.0.cast_const()),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&no_cookies),
            )
            .map_err(|e| format!("cookies off: {e}"))?;
            WinHttpSendRequest(request.0, None, None, 0, 0, 0).map_err(|e| failed("send", &e))?;
            set_receive_timeout(&request, deadline)?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut())
                .map_err(|e| failed("receive", &e))?;
            let status = query_u32(&request, WINHTTP_QUERY_STATUS_CODE)
                .ok_or_else(|| "no status code".to_owned())?;
            Ok(Response {
                request,
                _connection: connection,
                _session: session,
                status,
            })
        }
    }

    fn location(&self) -> Result<String, String> {
        let mut buffer = vec![0u16; LOCATION_MAX];
        let mut bytes = (buffer.len() * 2) as u32;
        // SAFETY: the buffer outlives the call, which writes at most `bytes` bytes into it.
        unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                WINHTTP_QUERY_LOCATION,
                PCWSTR::null(),
                Some(buffer.as_mut_ptr().cast()),
                &mut bytes,
                std::ptr::null_mut(),
            )
        }
        .map_err(|e| format!("a redirect without a usable Location: {e}"))?;
        let units = (bytes as usize / 2).min(buffer.len());
        String::from_utf16(&buffer[..units]).map_err(|_| "the Location is not text".to_owned())
    }

    fn body(&self, max: usize, deadline: Instant) -> Result<Vec<u8>, Refusal> {
        let declared = query_u64(&self.request, WINHTTP_QUERY_CONTENT_LENGTH);
        if declared.is_some_and(|length| length > max as u64) {
            return Err(Refusal::TooLarge(max));
        }
        let mut body = Vec::with_capacity(declared.map_or(0, |length| length as usize));
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            set_receive_timeout(&self.request, deadline).map_err(Refusal::Network)?;
            let mut read = 0u32;
            // SAFETY: `chunk` outlives the call, which writes at most its length into it.
            let done = unsafe {
                WinHttpReadData(
                    self.request.0,
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut read,
                )
            };
            if let Err(e) = done {
                return Err(if e.code() == HRESULT::from_win32(ERROR_WINHTTP_TIMEOUT) {
                    Refusal::Network("timed out".to_owned())
                } else if declared.is_some() {
                    Refusal::Truncated
                } else {
                    Refusal::Network(failed("read", &e))
                });
            }
            let read = read as usize;
            if read == 0 {
                break;
            }
            if body.len() + read > max {
                return Err(Refusal::TooLarge(max));
            }
            body.extend_from_slice(&chunk[..read]);
        }
        match declared {
            Some(length) if body.len() as u64 != length => Err(Refusal::Truncated),
            _ => Ok(body),
        }
    }
}

/// Lets the next receive on `request` wait only until `deadline`.
fn set_receive_timeout(request: &Handle, deadline: Instant) -> Result<(), String> {
    let left = left_ms(deadline)?.to_ne_bytes();
    // SAFETY: a request handle; the buffer outlives the call.
    unsafe {
        WinHttpSetOption(
            Some(request.0.cast_const()),
            WINHTTP_OPTION_RECEIVE_TIMEOUT,
            Some(&left),
        )
    }
    .map_err(|e| format!("receive timeout: {e}"))
}

/// A header as a number (`WINHTTP_QUERY_*`), if the answer has it.
fn query_u32(request: &Handle, header: u32) -> Option<u32> {
    let mut value = 0u32;
    let mut bytes = size_of::<u32>() as u32;
    // SAFETY: `value` outlives the call, which writes at most `bytes` bytes.
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            header | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut value as *mut u32).cast()),
            &mut bytes,
            std::ptr::null_mut(),
        )
    }
    .ok()
    .map(|()| value)
}

/// [`query_u32`] for a header that may not fit in 32 bits.
fn query_u64(request: &Handle, header: u32) -> Option<u64> {
    let mut value = 0u64;
    let mut bytes = size_of::<u64>() as u32;
    // SAFETY: as in `query_u32`.
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            header | WINHTTP_QUERY_FLAG_NUMBER64,
            PCWSTR::null(),
            Some((&mut value as *mut u64).cast()),
            &mut bytes,
            std::ptr::null_mut(),
        )
    }
    .ok()
    .map(|()| value)
}
