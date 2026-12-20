use thiserror::Error;

#[derive(Debug, Error)]
pub enum PolicyError {
    #[error(
        "invalid regex in custom format `{cf_name}` spec `{spec_name}` (`{pattern}`): {source}"
    )]
    InvalidRegex {
        cf_name: String,
        spec_name: String,
        pattern: String,
        #[source]
        source: regex::Error,
    },

    #[error("invalid field `{field}` in custom format `{cf_name}` spec `{spec_name}`: {message}")]
    InvalidSpecField {
        cf_name: String,
        spec_name: String,
        field: String,
        message: String,
    },

    #[error("unsupported specification `{implementation}` in custom format `{cf_name}`")]
    UnsupportedSpecification {
        cf_name: String,
        implementation: String,
    },

    #[error("unknown {dialect} quality source value `{value}`")]
    UnknownSourceValue {
        dialect: &'static str,
        value: String,
    },

    #[error("unknown quality modifier `{value}`")]
    UnknownQualityModifier { value: String },

    #[error("unknown release type `{value}`")]
    UnknownReleaseType { value: String },

    #[error("duplicate custom format `{name}`")]
    DuplicateCustomFormat { name: String },

    #[error("invalid policy input: {0}")]
    InvalidInput(String),

    #[error("rego compilation failed: {0}")]
    RegoCompile(String),

    #[error("rego evaluation failed: {0}")]
    RegoEval(String),

    #[error("unexpected rego policy result: {0}")]
    InvalidResult(String),

    #[error("json serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

pub type PolicyResult<T> = Result<T, PolicyError>;
