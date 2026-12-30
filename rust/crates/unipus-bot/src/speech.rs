//! OpenAI-compatible speech services for desktop audio transcription.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use unipus_core::config::Config;
use unipus_strategies::handlers::video::VideoTranscriber;
use url::Url;

const MEDIA_MAX_BYTES: u64 = 128 * 1024 * 1024;

/// OpenAI-compatible STT service used by video/audio question handlers.
#[derive(Clone)]
pub struct OpenAiCompatibleTranscriber {
    engine: String,
    base_url: String,
    api_key: String,
    model: String,
}

impl OpenAiCompatibleTranscriber {
    pub fn from_config(config: &Config) -> Self {
        Self {
            engine: config.stt_engine.trim().to_ascii_lowercase(),
            base_url: config.stt_base_url.trim().to_owned(),
            api_key: config.stt_api_key.trim().to_owned(),
            model: if config.stt_model.trim().is_empty() {
                "whisper-1".to_owned()
            } else {
                config.stt_model.trim().to_owned()
            },
        }
    }

    /// Local services need only an address. Cloud OpenAI-compatible services also need a key.
    pub fn enabled(&self) -> bool {
        match self.engine.as_str() {
            "local" => !self.base_url.trim().is_empty(),
            "openai" => !self.base_url.trim().is_empty() && !self.api_key.is_empty(),
            _ => false,
        }
    }

    fn transcribe_inner(&self, raw_url: &str) -> Result<String> {
        let media_url = normalize_media_url(raw_url);
        if media_url.is_empty() {
            bail!("音频地址为空");
        }
        let endpoint = resolve_stt_endpoint(&self.base_url)?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .context("创建 STT 请求客户端失败")?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("创建 STT 请求运行时失败")?;

        runtime.block_on(async {
            let media_response = client
                .get(&media_url)
                .header(
                    reqwest::header::USER_AGENT,
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/120 Safari/537.36",
                )
                .header(reqwest::header::REFERER, "https://ucontent.unipus.cn/")
                .send()
                .await
                .context("下载待转写音频失败")?
                .error_for_status()
                .context("下载待转写音频失败")?;
            if media_response
                .content_length()
                .is_some_and(|length| length > MEDIA_MAX_BYTES)
            {
                bail!("待转写媒体超过 128 MiB");
            }
            let media = media_response
                .bytes()
                .await
                .context("读取待转写音频失败")?;
            if media.is_empty() {
                bail!("待转写音频为空");
            }
            if media.len() as u64 > MEDIA_MAX_BYTES {
                bail!("待转写媒体超过 128 MiB");
            }

            let filename = Url::parse(&media_url)
                .ok()
                .and_then(|url| {
                    url.path_segments()
                        .and_then(|mut segments| segments.next_back())
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "audio.mp3".to_owned());
            let part = reqwest::multipart::Part::bytes(media.to_vec()).file_name(filename);
            let form = reqwest::multipart::Form::new()
                .text("model", self.model.clone())
                .part("file", part);
            let mut request = client.post(endpoint).multipart(form);
            if !self.api_key.is_empty() {
                request = request.bearer_auth(&self.api_key);
            }
            let response = request.send().await.context("发送 STT 请求失败")?;
            let status = response.status();
            if !status.is_success() {
                let body = response.text().await.unwrap_or_default();
                bail!("STT 服务返回 HTTP {status}: {}", truncate(&body, 180));
            }
            let payload: Value = response
                .json()
                .await
                .context("解析 STT 服务响应失败")?;
            let text = payload
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim();
            if text.is_empty() {
                bail!("STT 服务没有返回转写文本");
            }
            Ok(text.to_owned())
        })
    }
}

impl VideoTranscriber for OpenAiCompatibleTranscriber {
    fn transcribe(&self, video_url: &str, _duration: f64) -> String {
        if !self.enabled() {
            return String::new();
        }
        match self.transcribe_inner(video_url) {
            Ok(text) => text,
            Err(error) => {
                tracing::warn!("音频转写失败: {error:#}");
                String::new()
            }
        }
    }
}

fn normalize_media_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("//") {
        format!("https:{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

fn resolve_stt_endpoint(raw_base_url: &str) -> Result<String> {
    let trimmed = raw_base_url.trim();
    if trimmed.is_empty() {
        bail!("请先填写 STT 服务地址");
    }
    let mut url = Url::parse(trimmed).context("STT 服务地址无效")?;
    let path = url.path().trim_end_matches('/');
    if !path.ends_with("/audio/transcriptions") {
        url.set_path(&format!("{path}/audio/transcriptions"));
    }
    Ok(url.to_string())
}

fn truncate(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stt_endpoint_keeps_query_and_existing_endpoint() {
        assert_eq!(
            resolve_stt_endpoint("http://127.0.0.1:9000/v1?token=x").unwrap(),
            "http://127.0.0.1:9000/v1/audio/transcriptions?token=x"
        );
        assert_eq!(
            resolve_stt_endpoint("http://127.0.0.1:9000/v1/audio/transcriptions").unwrap(),
            "http://127.0.0.1:9000/v1/audio/transcriptions"
        );
    }

    #[test]
    fn local_stt_accepts_a_blank_key_but_cloud_stt_requires_one() {
        let mut config = Config::default();
        config.stt_base_url = "http://127.0.0.1:9000/v1".into();
        config.stt_engine = "local".into();
        assert!(OpenAiCompatibleTranscriber::from_config(&config).enabled());

        config.stt_engine = "openai".into();
        assert!(!OpenAiCompatibleTranscriber::from_config(&config).enabled());
        config.stt_api_key = "secret".into();
        assert!(OpenAiCompatibleTranscriber::from_config(&config).enabled());
    }

    #[test]
    fn protocol_relative_media_urls_are_resolved_as_https() {
        assert_eq!(
            normalize_media_url(" //media.example.test/audio.mp3 "),
            "https://media.example.test/audio.mp3"
        );
    }
}
