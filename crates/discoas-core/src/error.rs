//! 统一应用错误类型。
//!
//! 所有跨模块返回的 Result 统一用 AppError，避免每个模块各自定义错误类型。
//! 对照：本文件对应 Python 版散落在各模块的 `raise Exception(...)`。

use std::{
    fmt,
    time::{Duration, SystemTime},
};

/// 应用统一错误类型。
///
/// IO and JSON errors convert through `From`; callers decide how to present them.
#[derive(Debug)]
pub enum AppError {
    /// IO 错误：文件不存在、权限不足等。对应旧版 FileNotFoundError。
    Io(std::io::Error),
    /// JSON 序列化/反序列化错误。
    Json(serde_json::Error),
    /// HTTP 请求错误（reqwest）。
    Http(String),
    /// Detail endpoints that reject or throttle a request preserve the actual status.
    HttpStatus {
        status: u16,
        retry_after: Option<Duration>,
    },
    /// 平台不支持：未注册的平台名或 typename。
    UnsupportedPlatform(String),
    /// 配置/数据缺失：歌单 JSON 文件不存在等。
    NotFound(String),
    /// 平台接口抓取失败、解析失败、签名失败等业务错误。
    Platform(String),
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppError::Io(e) => write!(f, "IO 错误: {e}"),
            AppError::Json(e) => write!(f, "JSON 错误: {e}"),
            AppError::Http(msg) => write!(f, "网络错误: {msg}"),
            AppError::HttpStatus { status: 429, .. } => write!(f, "错误：请求过于频繁"),
            AppError::HttpStatus { status, .. } => {
                write!(f, "错误：平台请求被拒绝（HTTP {status}）")
            }
            AppError::UnsupportedPlatform(p) => write!(f, "不支持的平台: {p}"),
            AppError::NotFound(msg) => write!(f, "未找到: {msg}"),
            AppError::Platform(msg) => write!(f, "平台错误: {msg}"),
        }
    }
}

impl std::error::Error for AppError {}

impl AppError {
    /// A bounded category for diagnostics, without response text or URLs.
    pub(crate) fn diagnostic_code(&self) -> &'static str {
        match self {
            Self::HttpStatus { status: 405, .. } => "http_405",
            Self::HttpStatus { status: 429, .. } => "http_429",
            Self::HttpStatus { .. } => "http_client_error",
            Self::Http(message) => match message.as_str() {
                "错误：网络连接超时" => "timeout",
                "错误：无法连接服务器" => "connection_failed",
                "错误：访问受限" => "access_denied",
                "错误：来源不存在" => "http_404",
                "错误：请求过于频繁" => "http_429",
                "错误：平台数据无效" => "invalid_response",
                "错误：平台服务暂不可用" => "http_5xx",
                "错误：平台请求暂缓，请稍后重试" => "detail_cooldown",
                _ => "request_failed",
            },
            Self::NotFound(_) => "missing",
            Self::Json(_) => "invalid_response",
            Self::Io(_) => "io_failed",
            Self::UnsupportedPlatform(_) => "unsupported_platform",
            Self::Platform(message) => {
                let code = message
                    .strip_prefix("网易云返回业务码 ")
                    .or_else(|| {
                        message
                            .strip_prefix("QQ 音乐")?
                            .split_once("返回业务码 ")
                            .map(|(_, code)| code)
                    })
                    .and_then(|suffix| suffix.split_once(':'))
                    .map(|(code, _)| code.trim_matches('"'));
                match code.and_then(|code| code.parse::<u16>().ok()) {
                    Some(405) => "business_405",
                    Some(429) => "business_429",
                    Some(401 | 403) => "access_denied",
                    Some(404) => "http_404",
                    Some(500..=599) => "http_5xx",
                    _ if ["名称缺失", "歌曲信息不完整", "歌曲详情列表缺失"]
                        .iter()
                        .any(|part| message.contains(part)) =>
                    {
                        "missing"
                    }
                    _ => "platform_failed",
                }
            }
        }
    }

    pub(crate) fn blocks_detail_requests(&self) -> bool {
        matches!(
            self.diagnostic_code(),
            "http_405"
                | "business_405"
                | "http_429"
                | "business_429"
                | "access_denied"
                | "detail_cooldown"
        )
    }

    pub(crate) fn detail_backoff(&self) -> Option<Duration> {
        match self {
            Self::HttpStatus {
                status: 405 | 429,
                retry_after,
            } => Some(retry_after.unwrap_or(Duration::from_secs(30))),
            _ if matches!(
                self.diagnostic_code(),
                "http_405" | "business_405" | "http_429" | "business_429"
            ) =>
            {
                Some(Duration::from_secs(30))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_codes_and_missing_details_have_safe_diagnostic_categories() {
        for (error, expected) in [
            (AppError::Http("错误：网络连接超时".into()), "timeout"),
            (
                AppError::Platform("网易云返回业务码 \"429\": Too many requests".into()),
                "business_429",
            ),
            (
                AppError::Platform("QQ 音乐请求返回业务码 403: Denied".into()),
                "access_denied",
            ),
            (AppError::NotFound("歌曲详情未返回".into()), "missing"),
        ] {
            assert_eq!(error.diagnostic_code(), expected);
        }
    }

    #[tokio::test]
    async fn detail_http_errors_preserve_status_and_retry_after() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let handler = std::thread::spawn(move || {
            for response in [
                "405 Method Not Allowed\r\nAllow: POST",
                "429 Too Many Requests\r\nRetry-After: 42",
            ] {
                let (mut stream, _) = server.accept().unwrap();
                stream.read(&mut [0; 1024]).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 {response}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let error = check_http_response(client.get(&url).send().await.unwrap()).unwrap_err();
        assert_eq!(error.diagnostic_code(), "http_405");
        assert_eq!(error.detail_backoff(), Some(Duration::from_secs(30)));
        assert!(error.blocks_detail_requests());
        let error = check_http_response(client.get(&url).send().await.unwrap()).unwrap_err();
        assert_eq!(error.diagnostic_code(), "http_429");
        assert_eq!(error.detail_backoff(), Some(Duration::from_secs(42)));
        handler.join().unwrap();
    }
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::Io(e)
    }
}

impl From<serde_json::Error> for AppError {
    fn from(e: serde_json::Error) -> Self {
        AppError::Json(e)
    }
}

/// 模块统一 Result 别名。
pub type AppResult<T> = Result<T, AppError>;

pub(crate) fn check_http_response(response: reqwest::Response) -> AppResult<reqwest::Response> {
    let status = response.status().as_u16();
    if matches!(status, 405 | 429) {
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| {
                value
                    .trim()
                    .parse::<u64>()
                    .ok()
                    .map(Duration::from_secs)
                    .or_else(|| {
                        let date = httpdate::parse_http_date(value).ok()?;
                        Some(date.duration_since(SystemTime::now()).unwrap_or_default())
                    })
            });
        return Err(AppError::HttpStatus {
            status,
            retry_after,
        });
    }
    response.error_for_status().map_err(network_error)
}

/// Stable, short network categories. URLs and server responses never enter user messages.
pub fn network_error(error: reqwest::Error) -> AppError {
    let message = if error.is_timeout() {
        "错误：网络连接超时"
    } else if error.is_connect() {
        "错误：无法连接服务器"
    } else if let Some(status) = error.status() {
        match status.as_u16() {
            405 | 429 => {
                return AppError::HttpStatus {
                    status: status.as_u16(),
                    retry_after: None,
                }
            }
            401 | 403 => "错误：访问受限",
            404 => "错误：来源不存在",
            500..=599 => "错误：平台服务暂不可用",
            _ => "错误：平台请求失败",
        }
    } else if error.is_decode() {
        "错误：平台数据无效"
    } else {
        "错误：网络请求失败"
    };
    AppError::Http(message.into())
}
