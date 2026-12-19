use indexmap::IndexMap;
use rustarrr_domain::ExtensionError;
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Scalar {
    String(String),
    Int(i64),
    Float(f64),
    Bool(bool),
}

impl Scalar {
    pub fn as_string(&self) -> String {
        match self {
            Self::String(s) => s.clone(),
            Self::Int(n) => n.to_string(),
            Self::Float(f) => f.to_string(),
            Self::Bool(b) => b.to_string(),
        }
    }

    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Bool(b) => *b,
            Self::Int(n) => *n != 0,
            Self::Float(f) => *f != 0.0,
            Self::String(s) => !s.is_empty() && s != "false",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum FilterArgs {
    Single(Scalar),
    List(Vec<Scalar>),
}

impl FilterArgs {
    pub fn as_strings(&self) -> Vec<String> {
        match self {
            Self::Single(s) => vec![s.as_string()],
            Self::List(list) => list.iter().map(Scalar::as_string).collect(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CardigannDefinition {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default, rename = "type")]
    pub site_type: Option<String>,
    #[serde(default)]
    pub encoding: Option<String>,
    #[serde(default)]
    pub followredirect: Option<bool>,
    #[serde(default, rename = "requestDelay")]
    pub request_delay: Option<f64>,
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default)]
    pub legacylinks: Vec<String>,
    #[serde(default)]
    pub caps: Caps,
    #[serde(default)]
    pub settings: Vec<SettingDef>,
    #[serde(default)]
    pub login: Option<LoginDef>,
    pub search: SearchDef,
    #[serde(default)]
    pub download: Option<DownloadDef>,
}

impl CardigannDefinition {
    pub fn from_yaml_str(yaml: &str) -> Result<Self, ExtensionError> {
        serde_yaml_ng::from_str(yaml).map_err(|e| ExtensionError::InvalidInput {
            message: format!("invalid cardigann yaml: {e}"),
        })
    }

    pub fn default_config(&self) -> IndexMap<String, String> {
        let mut cfg = IndexMap::new();
        for setting in &self.settings {
            if let Some(default) = &setting.default {
                cfg.insert(setting.name.clone(), default.as_string());
            }
        }
        cfg
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Caps {
    #[serde(default)]
    pub categories: IndexMap<String, String>,
    #[serde(default)]
    pub categorymappings: Vec<CategoryMapping>,
    #[serde(default)]
    pub modes: IndexMap<String, Vec<String>>,
    #[serde(default)]
    pub allowrawsearch: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CategoryMapping {
    pub id: Scalar,
    pub cat: String,
    #[serde(default)]
    pub desc: Option<String>,
    #[serde(default)]
    pub default: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SettingDef {
    pub name: String,
    #[serde(rename = "type")]
    pub setting_type: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub default: Option<Scalar>,
    #[serde(default)]
    pub options: IndexMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoginDef {
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub submitpath: Option<String>,
    #[serde(default)]
    pub form: Option<String>,
    #[serde(default)]
    pub cookies: Vec<String>,
    #[serde(default)]
    pub inputs: IndexMap<String, Scalar>,
    #[serde(default)]
    pub selectorinputs: IndexMap<String, SelectorBlock>,
    #[serde(default)]
    pub getselectorinputs: IndexMap<String, SelectorBlock>,
    #[serde(default)]
    pub headers: IndexMap<String, Vec<String>>,
    #[serde(default)]
    pub error: Vec<ErrorBlock>,
    #[serde(default)]
    pub test: Option<PageTestBlock>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PageTestBlock {
    pub path: String,
    #[serde(default)]
    pub selector: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ErrorBlock {
    #[serde(default)]
    pub path: Option<String>,
    pub selector: String,
    #[serde(default)]
    pub message: Option<SelectorBlock>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SearchDef {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub paths: Vec<SearchPath>,
    #[serde(default, rename = "allowEmptyInputs")]
    pub allow_empty_inputs: bool,
    #[serde(default)]
    pub inputs: IndexMap<String, Scalar>,
    #[serde(default)]
    pub headers: IndexMap<String, Vec<String>>,
    #[serde(default)]
    pub keywordsfilters: Vec<FilterBlock>,
    #[serde(default)]
    pub preprocessingfilters: Vec<FilterBlock>,
    #[serde(default)]
    pub error: Vec<ErrorBlock>,
    pub rows: RowsDef,
    pub fields: IndexMap<String, SelectorBlock>,
}

impl SearchDef {
    pub fn effective_paths(&self) -> Vec<SearchPath> {
        if !self.paths.is_empty() {
            return self.paths.clone();
        }
        match &self.path {
            Some(path) => vec![SearchPath {
                path: path.clone(),
                method: None,
                followredirect: None,
                categories: Vec::new(),
                inputs: IndexMap::new(),
                inheritinputs: None,
                queryseparator: None,
                response: None,
            }],
            None => Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SearchPath {
    pub path: String,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub followredirect: Option<bool>,
    #[serde(default)]
    pub categories: Vec<Scalar>,
    #[serde(default)]
    pub inputs: IndexMap<String, Scalar>,
    #[serde(default)]
    pub inheritinputs: Option<bool>,
    #[serde(default)]
    pub queryseparator: Option<String>,
    #[serde(default)]
    pub response: Option<ResponseBlock>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResponseBlock {
    #[serde(rename = "type")]
    pub response_type: String,
    #[serde(default, rename = "noResultsMessage")]
    pub no_results_message: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RowsDef {
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub after: Option<usize>,
    #[serde(default)]
    pub attribute: Option<String>,
    #[serde(default)]
    pub optional: Option<bool>,
    #[serde(default)]
    pub multiple: Option<bool>,
    #[serde(default, rename = "missingAttributeEqualsNoResults")]
    pub missing_attribute_equals_no_results: Option<bool>,
    #[serde(default)]
    pub remove: Option<String>,
    #[serde(default)]
    pub filters: Vec<FilterBlock>,
    #[serde(default)]
    pub count: Option<SelectorBlock>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SelectorBlock {
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub attribute: Option<String>,
    #[serde(default)]
    pub optional: Option<bool>,
    #[serde(default)]
    pub default: Option<Scalar>,
    #[serde(default)]
    pub case: IndexMap<String, Scalar>,
    #[serde(default)]
    pub remove: Option<String>,
    #[serde(default)]
    pub text: Option<Scalar>,
    #[serde(default)]
    pub filters: Vec<FilterBlock>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FilterBlock {
    pub name: String,
    #[serde(default)]
    pub args: Option<FilterArgs>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DownloadDef {
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub selectors: Vec<SelectorBlock>,
    #[serde(default)]
    pub headers: IndexMap<String, Vec<String>>,
}
