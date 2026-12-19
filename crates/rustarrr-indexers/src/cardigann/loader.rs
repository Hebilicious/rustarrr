use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::Method;
use rustarrr_domain::ExtensionError;

use crate::cardigann::schema::CardigannDefinition;
use crate::http::HttpClient;

pub const DEFAULT_V12_BASE_URL: &str =
    "https://raw.githubusercontent.com/Prowlarr/Indexers/master/definitions/v12";
pub const DEFAULT_V11_BASE_URL: &str =
    "https://raw.githubusercontent.com/Prowlarr/Indexers/master/definitions/v11";

#[derive(Clone)]
pub struct DefinitionLoader {
    base_urls: Vec<String>,
    cache_dir: Option<PathBuf>,
    http: HttpClient,
}

impl DefinitionLoader {
    pub fn new(cache_dir: Option<PathBuf>, timeout: Duration) -> Result<Self, ExtensionError> {
        Self::with_base_urls(
            vec![
                DEFAULT_V12_BASE_URL.to_owned(),
                DEFAULT_V11_BASE_URL.to_owned(),
            ],
            cache_dir,
            timeout,
        )
    }

    pub fn with_base_urls(
        base_urls: Vec<String>,
        cache_dir: Option<PathBuf>,
        timeout: Duration,
    ) -> Result<Self, ExtensionError> {
        let http = HttpClient::new(timeout)?;
        Ok(Self {
            base_urls: base_urls
                .into_iter()
                .map(|u| u.trim_end_matches('/').to_owned())
                .collect(),
            cache_dir,
            http,
        })
    }

    pub async fn load(&self, id: &str) -> Result<CardigannDefinition, ExtensionError> {
        let clean_id = sanitize_id(id)?;
        if let Some(dir) = &self.cache_dir {
            let cached_path = dir.join(format!("{clean_id}.yml"));
            if cached_path.exists() {
                let yaml = tokio::fs::read_to_string(&cached_path).await.map_err(|e| {
                    ExtensionError::Internal {
                        message: format!("failed reading cached definition {clean_id}: {e}"),
                    }
                })?;
                return CardigannDefinition::from_yaml_str(&yaml);
            }
        }

        let yaml = self.fetch_remote(&clean_id).await?;
        let def = CardigannDefinition::from_yaml_str(&yaml)?;

        if let Some(dir) = &self.cache_dir {
            let _ = tokio::fs::create_dir_all(dir).await;
            let cached_path = dir.join(format!("{clean_id}.yml"));
            let _ = tokio::fs::write(&cached_path, &yaml).await;
        }

        Ok(def)
    }

    pub fn load_from_path(path: &Path) -> Result<CardigannDefinition, ExtensionError> {
        let yaml = std::fs::read_to_string(path).map_err(|e| ExtensionError::NotFound {
            message: format!("cannot read cardigann file {}: {e}", path.display()),
        })?;
        CardigannDefinition::from_yaml_str(&yaml)
    }

    async fn fetch_remote(&self, clean_id: &str) -> Result<String, ExtensionError> {
        let mut last_err = None;
        for base in &self.base_urls {
            let url = format!("{base}/{clean_id}.yml");
            match self.http.request(Method::GET, &url, None, None, true).await {
                Ok(resp) if (200..=299).contains(&resp.status) => {
                    return Ok(resp.body);
                }
                Ok(resp) if resp.status == 404 => {
                    last_err = Some(ExtensionError::NotFound {
                        message: format!("cardigann definition '{clean_id}' not found at {url}"),
                    });
                }
                Ok(resp) => {
                    last_err = Some(ExtensionError::Unavailable {
                        message: format!("HTTP {} fetching definition {url}", resp.status),
                    });
                }
                Err(e) => {
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| ExtensionError::NotFound {
            message: format!("no registry base_urls configured for '{clean_id}'"),
        }))
    }
}

fn sanitize_id(id: &str) -> Result<String, ExtensionError> {
    let trimmed = id.trim().trim_end_matches(".yml");
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(ExtensionError::InvalidInput {
            message: format!("invalid cardigann definition id '{id}'"),
        });
    }
    Ok(trimmed.to_ascii_lowercase())
}
