use crate::commands::{CmdResult, CommandError};
use std::{
    ffi::c_void,
    io::{self, Write},
    ptr,
    time::{Duration, Instant},
};
use url::{Host, Url};
use windows_sys::Win32::Networking::WinHttp::*;
use zeroize::Zeroizing;

const REQUEST_LIMIT: Duration = Duration::from_secs(25);

pub(crate) fn parse_url(input: &str) -> Option<Url> {
    let input = input.trim();
    if input.len() > 2048 || input.chars().any(char::is_control) {
        return None;
    }
    let url = Url::parse(input).ok()?;
    if url.scheme() != "https"
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
        || url.as_str().len() > 2048
    {
        return None;
    }
    Some(url)
}

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> CmdResult<Self> {
        if raw.is_null() {
            return Err(last_error());
        }
        Ok(Self(raw))
    }

    fn option(&self, name: u32, value: u32) -> CmdResult<()> {
        // WinHTTP copies the DWORD option before returning.
        status(unsafe { WinHttpSetOption(self.0, name, (&raw const value).cast(), 4) })
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // Each handle is exclusively owned, with children dropped before parents.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn last_error() -> CommandError {
    CommandError::External(format!("HTTPS: {}", io::Error::last_os_error()))
}

fn status(ok: i32) -> CmdResult<()> {
    if ok == 0 {
        Err(last_error())
    } else {
        Ok(())
    }
}

pub(crate) fn download(url: &Url, max_bytes: usize) -> CmdResult<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    download_to(url, max_bytes as u64, REQUEST_LIMIT, &mut *bytes)?;
    Ok(bytes)
}

pub(crate) fn download_to(
    url: &Url,
    max_bytes: u64,
    timeout: Duration,
    mut output: impl Write,
) -> CmdResult<()> {
    let host = match url.host().expect("validated HTTPS host") {
        Host::Domain(host) => host.to_owned(),
        Host::Ipv4(host) => host.to_string(),
        Host::Ipv6(host) => host.to_string(),
    };
    let host = wide(&host);
    let target = wide(&url[url::Position::BeforePath..]);
    let agent = wide("SAP Login Manager");
    let get = wide("GET");
    let refresh = wide("Cache-Control: no-cache\r\n");
    let deadline = Instant::now() + timeout;

    // All buffers remain valid through the synchronous calls. WinHTTP uses the
    // Windows proxy configuration and normal server certificate verification.
    let session = Handle::new(unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        )
    })?;
    status(unsafe { WinHttpSetTimeouts(session.0, 5000, 5000, 5000, 5000) })?;
    let connection = Handle::new(unsafe {
        WinHttpConnect(session.0, host.as_ptr(), url.port().unwrap_or(443), 0)
    })?;
    let request = Handle::new(unsafe {
        WinHttpOpenRequest(
            connection.0,
            get.as_ptr(),
            target.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    })?;
    request.option(
        WINHTTP_OPTION_DISABLE_FEATURE,
        WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION,
    )?;
    status(unsafe {
        WinHttpSendRequest(request.0, refresh.as_ptr(), u32::MAX, ptr::null(), 0, 0, 0)
    })?;
    status(unsafe { WinHttpReceiveResponse(request.0, ptr::null_mut()) })?;
    let mut code = 0u32;
    let mut size = 4u32;
    status(unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            (&raw mut code).cast(),
            &mut size,
            ptr::null_mut(),
        )
    })?;
    if code != 200 {
        return Err(CommandError::External(format!("HTTP {code}")));
    }

    let length = content_length(&request)?;
    if length.is_some_and(|length| length > max_bytes) {
        return Err(CommandError::External("HTTPS response too large".into()));
    }

    let mut total = 0u64;
    let mut buffer = Zeroizing::new([0u8; 64 * 1024]);
    loop {
        if Instant::now() >= deadline {
            return Err(CommandError::External("HTTPS request timed out".into()));
        }
        let mut count = 0u32;
        let limit = (max_bytes - total)
            .saturating_add(1)
            .min(buffer.len() as u64);
        status(unsafe {
            WinHttpReadData(
                request.0,
                buffer.as_mut_ptr().cast(),
                limit as u32,
                &mut count,
            )
        })?;
        if count == 0 {
            if length.is_some_and(|length| length != total) {
                return Err(CommandError::External("Incomplete HTTPS response".into()));
            }
            return Ok(());
        }
        total += u64::from(count);
        if total > max_bytes {
            return Err(CommandError::External("HTTPS response too large".into()));
        }
        output.write_all(&buffer[..count as usize])?;
    }
}

fn content_length(request: &Handle) -> CmdResult<Option<u64>> {
    // The numeric header flag reads a DWORD. Packages may approach 4 GiB.
    let mut value = [0u16; 32];
    let mut bytes = std::mem::size_of_val(&value) as u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH,
            ptr::null(),
            value.as_mut_ptr().cast(),
            &mut bytes,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_WINHTTP_HEADER_NOT_FOUND as i32) {
            Ok(None)
        } else {
            Err(CommandError::External(format!("HTTPS: {error}")))
        };
    }
    String::from_utf16_lossy(&value[..bytes as usize / 2])
        .trim_end_matches('\0')
        .parse()
        .map(Some)
        .map_err(|_| CommandError::External("Invalid Content-Length".into()))
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_subscription_urls() {
        assert_eq!(
            parse_url(" https://SAP.example.invalid/fur/connections.sapconfig ")
                .unwrap()
                .as_str(),
            "https://sap.example.invalid/fur/connections.sapconfig"
        );
        for input in [
            "http://sap.example.invalid/a",
            "file:///C:/a.sapconfig",
            "https://user@ sap.example.invalid/a",
            "https://user@sap.example.invalid/a",
            "https://sap.example.invalid/a#fragment",
            "https://sap.example.invalid:0/a",
            "https://sap.example.invalid/\na",
        ] {
            assert!(parse_url(input).is_none(), "accepted {input:?}");
        }
    }
}
