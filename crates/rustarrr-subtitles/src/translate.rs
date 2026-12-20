use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use reqwest::Client;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{SubtitleError, SubtitleResult};
use crate::guard::{GuardConfig, verify_script_share};
use crate::providers::{
    SecretString, build_same_origin_client, map_http_status, parse_base_url, read_bounded_body,
    redact_secret, resolve_same_origin_endpoint,
};
use crate::srt::Cue;

const MAX_LLM_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct LlmTranslatorConfig {
    pub base_url: String,
    pub api_key: SecretString,
    pub model: String,
    pub batch_size: usize,
    pub timeout: Duration,
}

impl LlmTranslatorConfig {
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: SecretString::new(api_key),
            model: model.into(),
            batch_size: 25,
            timeout: Duration::from_secs(60),
        }
    }
}

#[derive(Clone)]
pub struct LlmTranslator {
    base_url: Url,
    api_key: SecretString,
    model: String,
    batch_size: usize,
    http: Client,
}

impl fmt::Debug for LlmTranslator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LlmTranslator")
            .field("base_url", &self.base_url.as_str())
            .field("api_key", &self.api_key)
            .field("model", &self.model)
            .field("batch_size", &self.batch_size)
            .finish()
    }
}

#[derive(Debug, Serialize)]
struct ChatCompletionRequest<'a> {
    model: &'a str,
    temperature: f32,
    messages: Vec<ChatMessage<'a>>,
}

#[derive(Debug, Serialize)]
struct ChatMessage<'a> {
    role: &'a str,
    content: String,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatReplyMessage,
}

#[derive(Debug, Deserialize)]
struct ChatReplyMessage {
    content: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct IndexedLine {
    index: u32,
    text: String,
}

impl LlmTranslator {
    pub fn new(config: LlmTranslatorConfig) -> SubtitleResult<Self> {
        if config.api_key.expose().trim().is_empty() {
            return Err(SubtitleError::InvalidInput(
                "llm translator api_key must not be empty".to_owned(),
            ));
        }
        if config.model.trim().is_empty() {
            return Err(SubtitleError::InvalidInput(
                "llm translator model must not be empty".to_owned(),
            ));
        }
        let base_url = parse_base_url(&config.base_url, "llm translator")?;
        let mut headers = HeaderMap::new();
        let bearer = format!("Bearer {}", config.api_key.expose());
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&bearer).map_err(|_| {
                SubtitleError::InvalidInput(
                    "llm translator api_key contains invalid header characters".to_owned(),
                )
            })?,
        );
        let http = build_same_origin_client(&base_url, config.timeout, headers)?;
        Ok(Self {
            base_url,
            api_key: config.api_key,
            model: config.model,
            batch_size: config.batch_size.max(1),
            http,
        })
    }

    fn sanitize_error(&self, err: reqwest::Error) -> SubtitleError {
        let cleaned = redact_secret(&err.without_url().to_string(), self.api_key.expose());
        SubtitleError::Translation(format!("llm translation request failed: {cleaned}"))
    }

    pub async fn translate_cues(
        &self,
        source_cues: &[Cue],
        source_lang: &str,
        target_lang: &str,
        guard_config: &GuardConfig,
    ) -> SubtitleResult<Vec<Cue>> {
        if source_cues.is_empty() {
            return Err(SubtitleError::Translation(
                "cannot translate empty cue list".to_owned(),
            ));
        }

        let endpoint = resolve_same_origin_endpoint(&self.base_url, "v1/chat/completions")?;
        let mut translated = Vec::with_capacity(source_cues.len());

        for batch in source_cues.chunks(self.batch_size) {
            let input_lines: Vec<IndexedLine> = batch
                .iter()
                .map(|c| IndexedLine {
                    index: c.index,
                    text: c.text.clone(),
                })
                .collect();
            let serialized = serde_json::to_string(&input_lines)
                .map_err(|err| SubtitleError::Translation(err.to_string()))?;

            let req_body = ChatCompletionRequest {
                model: &self.model,
                temperature: 0.0,
                messages: vec![
                    ChatMessage {
                        role: "system",
                        content: format!(
                            "Translate each subtitle line from {source_lang} to {target_lang}. \
                             Return ONLY a JSON array of objects {{\"index\": <int>, \"text\": \"<translation>\"}} \
                             with the exact same count and indices."
                        ),
                    },
                    ChatMessage {
                        role: "user",
                        content: serialized,
                    },
                ],
            };

            let resp = self
                .http
                .post(endpoint.clone())
                .json(&req_body)
                .send()
                .await
                .map_err(|err| self.sanitize_error(err))?;

            if !resp.status().is_success() {
                return Err(SubtitleError::Provider(map_http_status(
                    resp.status(),
                    resp.headers(),
                    "llm translation",
                )));
            }

            let raw_body = read_bounded_body(resp, MAX_LLM_RESPONSE_BYTES, self.api_key.expose())
                .await
                .map_err(SubtitleError::Provider)?;
            let completion: ChatCompletionResponse =
                serde_json::from_slice(&raw_body).map_err(|err| {
                    SubtitleError::Translation(format!("llm response json decode failed: {err}"))
                })?;
            let content = completion
                .choices
                .first()
                .map(|c| c.message.content.trim())
                .ok_or_else(|| {
                    SubtitleError::Translation("llm response contained no choices".to_owned())
                })?;

            let parsed_lines = parse_translated_batch(content)?;
            if parsed_lines.len() != batch.len() {
                return Err(SubtitleError::Translation(format!(
                    "llm returned {} cues for batch of {}",
                    parsed_lines.len(),
                    batch.len()
                )));
            }

            let mut by_index: HashMap<u32, String> = HashMap::with_capacity(parsed_lines.len());
            for line in parsed_lines {
                if line.text.trim().is_empty() {
                    return Err(SubtitleError::Translation(format!(
                        "llm returned empty translation for cue {}",
                        line.index
                    )));
                }
                if by_index
                    .insert(line.index, line.text.trim().to_owned())
                    .is_some()
                {
                    return Err(SubtitleError::Translation(format!(
                        "llm returned duplicate cue index {}",
                        line.index
                    )));
                }
            }

            for orig in batch {
                let text = by_index.remove(&orig.index).ok_or_else(|| {
                    SubtitleError::Translation(format!(
                        "llm response missing cue index {}",
                        orig.index
                    ))
                })?;
                translated.push(Cue {
                    index: orig.index,
                    start_ms: orig.start_ms,
                    end_ms: orig.end_ms,
                    text,
                });
            }
        }

        verify_script_share(&translated, target_lang, guard_config)?;
        Ok(translated)
    }
}

fn parse_translated_batch(raw: &str) -> SubtitleResult<Vec<IndexedLine>> {
    let trimmed = raw.trim();
    let unfenced = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|s| s.strip_suffix("```"))
        .map(str::trim)
        .unwrap_or(trimmed);

    serde_json::from_str::<Vec<IndexedLine>>(unfenced)
        .map_err(|err| SubtitleError::Translation(format!("invalid llm json batch: {err}")))
}
