use crate::app_db::{get_app_database, LlmConfig};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::command;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum LlmError {
    #[error("Failed to translate to SQL: {0}")]
    TranslationFailed(String),
    #[error("Destructive query detected: {0}")]
    DestructiveQuery(String),
    #[error("API request failed: {0}")]
    ApiRequestFailed(String),
    #[error("No AI CLI or API key configured. Install a supported CLI (Antigravity, Claude, Gemini, Codex) or set an API key in Settings > AI Model.")]
    ApiKeyNotFound,
    #[error("LLM provider not configured. Please configure your AI model in Settings.")]
    NotConfigured,
}

/// Query explanation response
#[derive(Serialize, Deserialize)]
pub struct QueryExplanation {
    pub summary: String,
    #[serde(default)]
    pub clauses: Vec<ClauseExplanation>,
    #[serde(default)]
    pub tables_involved: Vec<String>,
    #[serde(default)]
    pub potential_issues: Vec<String>,
    #[serde(default)]
    pub optimization_tips: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub struct ClauseExplanation {
    pub clause_type: String,
    pub content: String,
    pub explanation: String,
}

// ============ LLM Provider Abstraction ============

/// Get the current LLM config from database, falling back to an installed local
/// AI CLI or environment-variable API key when no explicit config is set.
fn get_llm_settings() -> Result<LlmConfig, LlmError> {
    let db = get_app_database().map_err(|e| LlmError::ApiRequestFailed(e.to_string()))?;

    let config = db.get_llm_config()
        .map_err(|e| LlmError::ApiRequestFailed(e.to_string()))?;

    match config {
        Some(c) if crate::cli_llm::is_cli_provider(&c.provider) => {
            if crate::cli_llm::is_cli_provider_available_sync(&c.provider, c.api_url.as_deref()) {
                Ok(c)
            } else {
                Err(LlmError::NotConfigured)
            }
        }
        Some(c) if c.provider == "ollama" || !c.api_key.is_empty() => Ok(c),
        Some(mut c) => {
            // Fall back to env var if api_key is empty, or auto-detect an installed CLI.
            if let Ok(env_key) = std::env::var("GEMINI_API_KEY") {
                c.api_key = env_key;
                Ok(c)
            } else if let Ok(env_key) = std::env::var("OPENAI_API_KEY") {
                c.api_key = env_key;
                Ok(c)
            } else if let Some((cli_provider, _)) = crate::cli_llm::detect_first_installed_cli_sync() {
                Ok(LlmConfig {
                    provider: cli_provider,
                    model: String::new(),
                    api_key: String::new(),
                    api_url: None,
                    created_at: String::new(),
                    updated_at: String::new(),
                })
            } else {
                Err(LlmError::ApiKeyNotFound)
            }
        }
        None => {
            // No saved config yet: prefer an already-installed local AI CLI (zero-config),
            // then fall back to env var API keys.
            if let Some((cli_provider, _)) = crate::cli_llm::detect_first_installed_cli_sync() {
                Ok(LlmConfig {
                    provider: cli_provider,
                    model: String::new(),
                    api_key: String::new(),
                    api_url: None,
                    created_at: String::new(),
                    updated_at: String::new(),
                })
            } else if let Ok(api_key) = std::env::var("GEMINI_API_KEY") {
                Ok(LlmConfig {
                    provider: "gemini".to_string(),
                    model: default_model("gemini"),
                    api_key,
                    api_url: None,
                    created_at: String::new(),
                    updated_at: String::new(),
                })
            } else if let Ok(api_key) = std::env::var("OPENAI_API_KEY") {
                Ok(LlmConfig {
                    provider: "openai".to_string(),
                    model: default_model("openai"),
                    api_key,
                    api_url: None,
                    created_at: String::new(),
                    updated_at: String::new(),
                })
            } else {
                Err(LlmError::ApiKeyNotFound)
            }
        }
    }
}

/// Shared picker/default catalog, embedded at build time. Existing saved models stay pinned.
pub fn default_model(provider: &str) -> String {
    let catalog: serde_json::Value = serde_json::from_str(include_str!("../resources/llm-models.json")).expect("valid embedded model catalog");
    catalog["providers"].as_array().and_then(|providers| providers.iter().find(|row| row["id"] == provider))
        .and_then(|row| row["models"][0].as_str()).unwrap_or("").to_string()
}

/// Build the API URL for a given provider and model.
/// For Gemini, the API key is sent via header instead of query parameter to avoid
/// leaking it in logs, error messages, or proxy traces.
fn build_api_url(config: &LlmConfig) -> String {
    if let Some(ref url) = config.api_url {
        if !url.is_empty() {
            return url.clone();
        }
    }

    match config.provider.as_str() {
        "gemini" => format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent",
            config.model
        ),
        "openai" => "https://api.openai.com/v1/chat/completions".to_string(),
        "anthropic" => "https://api.anthropic.com/v1/messages".to_string(),
        "ollama" => {
            let base = config.api_url.as_deref().unwrap_or("http://localhost:11434");
            format!("{}/api/generate", base)
        }
        "deepseek" => "https://api.deepseek.com/v1/chat/completions".to_string(),
        "groq" => "https://api.groq.com/openai/v1/chat/completions".to_string(),
        _ => config.api_url.clone().unwrap_or_default(),
    }
}

/// Strip sensitive data (API keys, passwords, connection strings) from error messages
/// before they reach the frontend.
fn sanitize_error(msg: &str) -> String {
    let mut sanitized = msg.to_string();
    let patterns = ["key=", "apikey=", "api_key=", "password=", "token="];
    for pattern in patterns {
        if let Some(pos) = sanitized.to_lowercase().find(pattern) {
            let start = pos + pattern.len();
            if let Some(end) = sanitized[start..].find(|c: char| c == '&' || c == ' ' || c == '"' || c == '\'') {
                sanitized.replace_range(start..start + end, "***");
            } else {
                sanitized.truncate(start);
                sanitized.push_str("***");
            }
        }
    }
    let conn_prefixes = ["postgresql://", "postgres://", "mysql://", "mongodb://", "redis://"];
    for prefix in conn_prefixes {
        if let Some(pos) = sanitized.find(prefix) {
            if let Some(end) = sanitized[pos..].find(|c: char| c == ' ' || c == '"' || c == '\'') {
                sanitized.replace_range(pos..pos + end, "[connection-string-redacted]");
            } else {
                sanitized.truncate(pos);
                sanitized.push_str("[connection-string-redacted]");
            }
        }
    }
    sanitized
}

/// Build the request body for a given provider
fn build_request_body(config: &LlmConfig, prompt: &str) -> serde_json::Value {
    match config.provider.as_str() {
        "gemini" => json!({
            "contents": [{
                "parts": [{ "text": prompt }]
            }]
        }),
        "openai" => {
            let mut body = json!({ "model": config.model, "messages": [
                { "role": "system", "content": "You are a helpful SQL assistant." },
                { "role": "user", "content": prompt }
            ] });
            // Reasoning model defaults reject sampling parameters; preserve legacy sampling behavior.
            if !["gpt-5", "gpt-6", "o1", "o3", "o4"].iter().any(|prefix| config.model.starts_with(prefix)) { body["temperature"] = json!(0.2); }
            body
        }
        "deepseek" | "groq" => json!({
            "model": config.model,
            "messages": [
                { "role": "system", "content": "You are a helpful SQL assistant." },
                { "role": "user", "content": prompt }
            ],
            "temperature": 0.2
        }),
        "anthropic" => json!({
            "model": config.model,
            "max_tokens": 4096,
            "messages": [
                { "role": "user", "content": prompt }
            ]
        }),
        "ollama" => json!({
            "model": config.model,
            "prompt": prompt,
            "stream": false
        }),
        // For custom/unknown providers, try OpenAI-compatible format
        _ => json!({
            "model": config.model,
            "messages": [
                { "role": "system", "content": "You are a helpful SQL assistant." },
                { "role": "user", "content": prompt }
            ],
            "temperature": 0.2
        }),
    }
}

/// Parse the response text from different provider formats
fn parse_response_text(config: &LlmConfig, response_json: &serde_json::Value) -> Result<String, LlmError> {
    match config.provider.as_str() {
        "gemini" => {
            response_json
                .get("candidates")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("content"))
                .and_then(|c| c.get("parts"))
                .and_then(|p| p.get(0))
                .and_then(|p| p.get("text"))
                .and_then(|t| t.as_str())
                .map(|s| s.to_string())
                .ok_or_else(|| LlmError::TranslationFailed("No response from Gemini".to_string()))
        }
        "openai" | "deepseek" | "groq" => {
            response_json
                .get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("message"))
                .and_then(|m| m.get("content"))
                .and_then(|t| t.as_str())
                .map(|s| s.to_string())
                .ok_or_else(|| LlmError::TranslationFailed("No response from OpenAI-compatible API".to_string()))
        }
        "anthropic" => {
            response_json
                .get("content")
                .and_then(|c| c.as_array())
                .map(|blocks| blocks.iter().filter(|block| block["type"] == "text")
                    .filter_map(|block| block["text"].as_str()).collect::<Vec<_>>().join(""))
                .filter(|text| !text.is_empty())
                .ok_or_else(|| LlmError::TranslationFailed("No text response from Anthropic".to_string()))
        }
        "ollama" => {
            response_json
                .get("response")
                .and_then(|t| t.as_str())
                .map(|s| s.to_string())
                .ok_or_else(|| LlmError::TranslationFailed("No response from Ollama".to_string()))
        }
        // Try OpenAI format, then Gemini format, then raw
        _ => {
            // Try OpenAI format
            if let Some(text) = response_json.get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("message"))
                .and_then(|m| m.get("content"))
                .and_then(|t| t.as_str()) {
                return Ok(text.to_string());
            }
            // Try Gemini format
            if let Some(text) = response_json.get("candidates")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("content"))
                .and_then(|c| c.get("parts"))
                .and_then(|p| p.get(0))
                .and_then(|p| p.get("text"))
                .and_then(|t| t.as_str()) {
                return Ok(text.to_string());
            }
            Err(LlmError::TranslationFailed("Could not parse response from custom provider".to_string()))
        }
    }
}

/// Main function to call any configured LLM provider (local CLI or HTTP API)
async fn call_llm_api(prompt: &str) -> Result<String, LlmError> {
    let config = get_llm_settings()?;

    if crate::cli_llm::is_cli_provider(&config.provider) {
        return crate::cli_llm::call_cli_llm(
            &config.provider,
            &config.model,
            config.api_url.as_deref(),
            prompt,
        )
        .await
        .map_err(LlmError::ApiRequestFailed);
    }

    let url = build_api_url(&config);
    let body = build_request_body(&config, prompt);

    let client = reqwest::Client::new();
    let mut request = client.post(&url).json(&body);

    match config.provider.as_str() {
        "gemini" => {
            request = request.header("x-goog-api-key", &config.api_key);
        }
        "openai" | "deepseek" | "groq" => {
            request = request.header("Authorization", format!("Bearer {}", config.api_key));
        }
        "anthropic" => {
            request = request
                .header("x-api-key", &config.api_key)
                .header("anthropic-version", "2023-06-01");
        }
        "ollama" => {}
        _ => {
            if !config.api_key.is_empty() {
                request = request.header("Authorization", format!("Bearer {}", config.api_key));
            }
        }
    }

    let response = request
        .send()
        .await
        .map_err(|e| LlmError::ApiRequestFailed(sanitize_error(&e.to_string())))?;

    if !response.status().is_success() {
        let status = response.status();
        let error_text = response.text().await.unwrap_or_default();
        return Err(LlmError::ApiRequestFailed(format!(
            "API returned status {}: {}",
            status, sanitize_error(&error_text)
        )));
    }

    let response_json: serde_json::Value = response
        .json()
        .await
        .map_err(|e| LlmError::TranslationFailed(e.to_string()))?;

    parse_response_text(&config, &response_json)
}

// ============ Utility ============

pub fn contains_destructive_keywords(query: &str) -> bool {
    let destructive_keywords = [
        "DROP", "DELETE", "UPDATE", "TRUNCATE", "ALTER", "INSERT",
        "CREATE", "GRANT", "REVOKE", "EXEC", "EXECUTE",
    ];
    let normalized = query
        .replace("/*", " ").replace("*/", " ")
        .replace("--", " ");
    let upper_query = normalized.to_uppercase();
    destructive_keywords
        .iter()
        .any(|&keyword| {
            upper_query.split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|word| word == keyword)
        })
}

/// Validates that a query is read-only (SELECT, SHOW, DESCRIBE, EXPLAIN, WITH, PRAGMA).
/// Used for AI-generated queries to prevent unintended mutations.
fn is_read_only_query(query: &str) -> bool {
    let trimmed = query.trim()
        .trim_start_matches("```sql")
        .trim_start_matches("```")
        .trim();
    let upper = trimmed.to_uppercase();
    let first_word = upper.split_whitespace().next().unwrap_or("");
    matches!(first_word, "SELECT" | "SHOW" | "DESCRIBE" | "DESC" | "EXPLAIN" | "WITH" | "PRAGMA")
}

/// Public wrapper so schema_kb.rs can call the LLM
pub async fn call_llm_api_pub(prompt: &str) -> Result<String, LlmError> {
    call_llm_api(prompt).await
}

/// Check if an LLM provider is configured with an API key
pub fn is_llm_configured() -> bool {
    get_llm_settings().is_ok()
}

// ============ Public API (Tauri Commands) ============

/// What query dialect is appropriate for the given engine. Used both to pick a
/// prompt template and to decide which post-processing rules apply.
#[derive(Debug, PartialEq, Eq)]
pub enum QueryDialect {
    Sql,
    Mongo,
    Redis,
    Firestore,
    FirebaseRtdb,
}

impl QueryDialect {
    pub fn for_engine(engine: &str) -> Self {
        match engine {
            "mongodb" => QueryDialect::Mongo,
            "redis" => QueryDialect::Redis,
            "firestore" => QueryDialect::Firestore,
            "firebase_rtdb" => QueryDialect::FirebaseRtdb,
            _ => QueryDialect::Sql,
        }
    }

    pub fn is_sql(&self) -> bool {
        matches!(self, QueryDialect::Sql)
    }
}

fn build_translation_prompt(
    engine: &str,
    dialect: &QueryDialect,
    query: &str,
    schema_context: &str,
    table_names: &[String],
) -> String {
    match dialect {
        QueryDialect::Sql => {
            let quote = |name: &str| match engine {
                "mysql" | "mariadb" => format!("`{}`", name),
                "mssql" => format!("[{}]", name),
                _ => format!("\"{}\"", name),
            };
            let exact_tables: Vec<String> = table_names
                .iter()
                .map(|t| format!("  - {} (use EXACTLY this spelling and casing)", quote(t)))
                .collect();
            let exact_tables_str = exact_tables.join("\n");
            format!(
                r#"You are a {engine} database expert generating SQL queries.

## EXACT TABLE NAMES IN THIS DATABASE (copy character-for-character, including case):
{exact_tables_str}

STOP: Before writing any SQL, look at the table names above. Do not invent table names. Do not pluralize or lowercase them.

## Full Database Schema:
{schema_context}

## Question to answer:
"{query}"

Write a single SQL query that answers the question using ONLY the tables and columns listed above.
- Use the exact table name spelling (e.g. if the table is "User", write "User", NOT "users" or "Users")
- Quote all identifiers
- Return ONLY the raw SQL query with no explanation, no markdown, no code fences"#,
            )
        }
        QueryDialect::Firestore => {
            let exact_collections: String = table_names
                .iter()
                .map(|t| format!("  - {} (use EXACTLY this spelling and casing)", t))
                .collect::<Vec<_>>()
                .join("\n");
            format!(
                r#"You are a Firebase Firestore expert. Convert the question into a Firestore query in the project's compact format.

## EXACT COLLECTION NAMES IN THIS DATABASE (copy character-for-character):
{exact_collections}

## Schema:
{schema_context}

## Question to answer:
"{query}"

## Output format:
- To list all top-level collections in the database, output:
    _collections
- To list every document in a collection, output the collection name only:
    Profiles
- To filter / order / limit, output the collection name, then a dot, then a JSON object with any of these keys:
    where, orderBy, limit, offset, select
  Each follows the Firestore REST `structuredQuery` shape. Example:
    Profiles.{{"where":{{"fieldFilter":{{"field":{{"fieldPath":"age"}},"op":"GREATER_THAN","value":{{"integerValue":"30"}}}}}},"limit":10}}

Rules:
- DO NOT generate SQL. Firestore does not understand SQL.
- Use ONLY collection names from the list above (or `_collections` to list collections).
- Return ONLY the query, no markdown, no code fences, no explanation."#,
            )
        }
        QueryDialect::FirebaseRtdb => {
            let exact_paths: String = table_names
                .iter()
                .map(|t| format!("  - /{}", t))
                .collect::<Vec<_>>()
                .join("\n");
            format!(
                r#"You are a Firebase Realtime Database expert. Convert the question into an RTDB path query.

## EXACT TOP-LEVEL PATHS:
{exact_paths}

## Schema:
{schema_context}

## Question to answer:
"{query}"

## Output format:
- A path like `users` or `messages/123`.
- Optionally followed by `?orderBy="$key"&limitToFirst=20` style URL params (use Firebase REST query syntax).

Rules:
- DO NOT generate SQL. Realtime Database does not understand SQL.
- Use ONLY paths derived from the top-level keys above.
- Return ONLY the path/query, no markdown, no code fences, no explanation."#,
            )
        }
        QueryDialect::Mongo => format!(
            r#"You are a MongoDB expert. Convert the question into a MongoDB query in the project's compact format.

## Schema:
{schema_context}

## Question:
"{query}"

## Output format:
- `collectionName` to scan a collection
- `collectionName.[{{...stage...}}, ...]` to run an aggregation pipeline (JSON array)

Return ONLY the query, no markdown, no explanation."#,
        ),
        QueryDialect::Redis => format!(
            r#"You are a Redis expert. Convert the question into one or more Redis commands.

## Schema:
{schema_context}

## Question:
"{query}"

Return ONLY the commands (one per line), no markdown, no explanation."#,
        ),
    }
}

fn strip_codefences(s: &str) -> String {
    s.trim()
        .trim_start_matches("```sql")
        .trim_start_matches("```javascript")
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim()
        .to_string()
}

/// Translate with full schema context passed from the frontend
pub async fn translate_with_schema(
    query: &str,
    schema_context: &str,
    table_names: &[String],
    engine: &str,
) -> Result<String, LlmError> {
    let dialect = QueryDialect::for_engine(engine);
    let prompt = build_translation_prompt(engine, &dialect, query, schema_context, table_names);

    let raw = call_llm_api(&prompt).await?;
    let mut translated = strip_codefences(&raw);

    if dialect.is_sql() {
        if !is_read_only_query(&translated) || contains_destructive_keywords(&translated) {
            return Err(LlmError::DestructiveQuery(translated));
        }
        translated = fix_table_name_casing(&translated, table_names, engine);
    } else if contains_destructive_keywords(&translated) {
        return Err(LlmError::DestructiveQuery(translated));
    }

    Ok(translated)
}

/// Correct any table names in the SQL that differ only in case from known table names
fn fix_table_name_casing(sql: &str, table_names: &[String], engine: &str) -> String {
    let mut result = sql.to_string();
    for name in table_names {
        // Match quoted variants that differ in case: "users", "Users", etc.
        let lower = name.to_lowercase();
        let upper = name.to_uppercase();

        let (open, close) = match engine {
            "mysql" | "mariadb" => ("`", "`"),
            "mssql" => ("[", "]"),
            _ => ("\"", "\""),
        };

        // Build regex-like replacement for case-insensitive quoted identifiers
        // Try common wrong-case variants
        let variants = vec![
            format!("{}{}{}", open, lower, close),
            format!("{}{}{}", open, upper, close),
            format!("{}{}{}", open, capitalize(&lower), close),
            format!("{}{}{}", open, name, close), // already correct
        ];

        let correct = format!("{}{}{}", open, name, close);

        for variant in &variants {
            if variant != &correct {
                // Case-insensitive string replace
                let variant_lower = variant.to_lowercase();
                let result_lower = result.to_lowercase();
                if let Some(pos) = result_lower.find(&variant_lower) {
                    result = format!("{}{}{}", &result[..pos], correct, &result[pos + variant.len()..]);
                }
            }
        }
    }
    result
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        None => String::new(),
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
    }
}

pub async fn translate_to_sql(query: &str) -> Result<String, LlmError> {
    let prompt = format!(
        r#"Translate the following natural language query into a PostgreSQL-compatible SQL query: "{}"

Rules:
- Always double-quote table and column names to handle reserved words and case sensitivity (e.g. "User", "Order", "public"."User")
- Only return the SQL query, nothing else
- Do not include markdown formatting"#,
        query
    );

    let sql_query = call_llm_api(&prompt).await?;

    let sql_query = sql_query
        .trim()
        .trim_start_matches("```sql")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim()
        .to_string();

    if !is_read_only_query(&sql_query) || contains_destructive_keywords(&sql_query) {
        return Err(LlmError::DestructiveQuery(sql_query));
    }

    Ok(sql_query)
}

#[command]
pub async fn explain_query(sql_query: &str) -> Result<QueryExplanation, String> {
    let prompt = format!(
        r#"Analyze this SQL query and provide a detailed explanation in JSON format:

SQL Query: {}

Return a JSON object with this exact structure (no markdown, just pure JSON):
{{
    "summary": "A brief one-sentence description of what this query does",
    "clauses": [
        {{
            "clause_type": "SELECT|FROM|WHERE|JOIN|GROUP BY|ORDER BY|etc",
            "content": "The actual SQL content of this clause",
            "explanation": "What this clause does in plain English"
        }}
    ],
    "tables_involved": ["list", "of", "table", "names"],
    "potential_issues": ["Any potential performance or logic issues"],
    "optimization_tips": ["Suggestions to improve the query"]
}}

Only return valid JSON, no additional text or markdown."#,
        sql_query
    );

    let response = call_llm_api(&prompt).await.map_err(|e| e.to_string())?;

    let cleaned_response = response
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();

    match serde_json::from_str::<QueryExplanation>(cleaned_response) {
        Ok(explanation) => Ok(explanation),
        Err(_) => {
            Ok(QueryExplanation {
                summary: response.lines().next().unwrap_or("Query analysis").to_string(),
                clauses: vec![],
                tables_involved: vec![],
                potential_issues: vec![],
                optimization_tips: vec![response],
            })
        }
    }
}

#[command]
pub async fn suggest_query_improvements(sql_query: &str, db_type: &str) -> Result<String, String> {
    let prompt = format!(
        r#"You are a {} database expert. Analyze this SQL query and suggest improvements:

SQL Query: {}

Provide:
1. Performance optimizations (indexing suggestions, query restructuring)
2. Best practices violations
3. Rewritten query if applicable
4. Explanation of each suggestion

Keep the response concise but informative."#,
        db_type, sql_query
    );

    call_llm_api(&prompt).await.map_err(|e| e.to_string())
}

/// Translation result with rich metadata
#[derive(Serialize, Deserialize)]
pub struct TranslationResult {
    pub query: String,
    pub query_language: String,
    pub tables_used: Vec<String>,
    pub confidence: f32,
    pub explanation: String,
}

/// Chart configuration returned by AI
#[derive(Serialize, Deserialize)]
pub struct ChartConfig {
    pub chart_type: String,
    pub title: String,
    pub x_axis: ChartAxis,
    pub y_axis: ChartAxis,
    pub series: Vec<ChartSeries>,
    pub explanation: String,
}

#[derive(Serialize, Deserialize)]
pub struct ChartAxis {
    pub field: String,
    pub label: String,
}

#[derive(Serialize, Deserialize)]
pub struct ChartSeries {
    pub field: String,
    pub label: String,
    pub color: Option<String>,
}

/// KB-aware natural language to query translation
pub async fn translate_to_query_with_kb(
    natural_language: &str,
    connection_id: &str,
    engine: &str,
) -> Result<TranslationResult, LlmError> {
    use crate::schema_kb;

    // Try to load KB context
    let schema_context = match schema_kb::get_schema_kb(connection_id) {
        Ok(Some(kb)) => schema_kb::build_schema_context(&kb),
        _ => String::new(),
    };

    let query_language = match engine {
        "mongodb" => "MongoDB Aggregation Pipeline (JSON array)",
        "redis" => "Redis commands",
        "firestore" => "Firestore compact query (collectionName or collectionName.{structuredQuery JSON})",
        "firebase_rtdb" => "Firebase Realtime Database path (e.g. users or messages?orderBy=\"$key\"&limitToFirst=20)",
        _ => "SQL",
    };

    let dialect_hint = match engine {
        "postgres" => "PostgreSQL dialect. Double-quote identifiers.",
        "mysql" | "mariadb" => "MySQL dialect. Backtick-quote identifiers.",
        "sqlite" => "SQLite dialect.",
        "mssql" => "T-SQL (SQL Server) dialect.",
        "mongodb" => "MongoDB aggregation pipeline as JSON array.",
        "redis" => "Redis commands, one per line.",
        "firestore" => "Firestore: `_collections` to list collections, collectionName to list docs, OR collectionName.{structuredQuery JSON}. Never SQL.",
        "firebase_rtdb" => "Realtime DB REST path syntax. Never SQL.",
        _ => "Standard SQL.",
    };

    let has_context = !schema_context.is_empty();

    let prompt = if has_context {
        format!(
            r#"You are a database query expert. Convert the natural language question into a {} query.

{}

## User Question:
{}

## Instructions:
- Use {} 
- Only return the query itself, no markdown, no explanation
- Do not include destructive operations (DROP, DELETE, TRUNCATE, ALTER, UPDATE)
- For SQL: use appropriate quoting for identifiers
- For MongoDB: return a valid JSON aggregation pipeline array
- For Redis: return the commands, one per line
- After the query, on a new line starting with "TABLES:", list the table/collection names used separated by commas
- After that, on a new line starting with "EXPLANATION:", write one sentence explaining what the query does
- After that, on a new line starting with "CONFIDENCE:", write a number 0.0-1.0"#,
            query_language,
            schema_context,
            natural_language,
            dialect_hint,
        )
    } else {
        format!(
            r#"Convert this natural language question into a {} query: "{}"

Use {}
Only return the query, no markdown, no explanation."#,
            query_language, natural_language, dialect_hint,
        )
    };

    let response = call_llm_api(&prompt).await?;

    // Parse the response
    let lines: Vec<&str> = response.lines().collect();
    let mut query_lines: Vec<&str> = Vec::new();
    let mut tables_used: Vec<String> = Vec::new();
    let mut explanation = String::new();
    let mut confidence: f32 = 0.5;
    let mut in_query = true;

    for line in &lines {
        if line.starts_with("TABLES:") {
            in_query = false;
            let tables_str = line.trim_start_matches("TABLES:").trim();
            tables_used = tables_str.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
        } else if line.starts_with("EXPLANATION:") {
            in_query = false;
            explanation = line.trim_start_matches("EXPLANATION:").trim().to_string();
        } else if line.starts_with("CONFIDENCE:") {
            in_query = false;
            confidence = line.trim_start_matches("CONFIDENCE:").trim().parse().unwrap_or(0.5);
        } else if in_query {
            query_lines.push(line);
        }
    }

    let query = query_lines.join("\n")
        .trim()
        .trim_start_matches("```sql")
        .trim_start_matches("```javascript")
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim()
        .to_string();

    // If no structured parsing worked, use the whole response as the query
    let query = if query.is_empty() {
        response.trim()
            .trim_start_matches("```sql")
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim()
            .to_string()
    } else {
        query
    };

    let is_sql_engine = !matches!(engine, "mongodb" | "redis" | "firestore" | "firebase_rtdb");
    if is_sql_engine && (!is_read_only_query(&query) || contains_destructive_keywords(&query)) {
        return Err(LlmError::DestructiveQuery(query));
    }
    if !is_sql_engine && contains_destructive_keywords(&query) {
        return Err(LlmError::DestructiveQuery(query));
    }

    let ql = match engine {
        "mongodb" => "mql",
        "redis" => "redis",
        "firestore" => "firestore",
        "firebase_rtdb" => "firebase_rtdb",
        _ => "sql",
    };

    Ok(TranslationResult {
        query,
        query_language: ql.to_string(),
        tables_used,
        confidence,
        explanation,
    })
}

/// Generate chart configuration from query result data
pub async fn generate_chart_config(
    data: &str,
    columns: &[String],
    query: &str,
    engine: &str,
) -> Result<ChartConfig, LlmError> {
    let prompt = format!(
        r#"Analyze this query result data and return the optimal chart configuration as JSON.

Original question: "{}"
Database: {}
Columns: {}
Sample data (up to 50 rows): {}

Return a JSON object with this exact structure (no markdown):
{{
  "chart_type": "bar|line|area|pie|scatter|table",
  "title": "descriptive chart title",
  "x_axis": {{"field": "column_name", "label": "X axis label"}},
  "y_axis": {{"field": "column_name", "label": "Y axis label"}},
  "series": [{{"field": "column_name", "label": "series label"}}],
  "explanation": "one sentence explaining why this chart type was chosen"
}}

Rules:
- Choose bar chart for comparisons across categories
- Choose line/area for time series or trends  
- Choose pie for proportions/percentages (max 8 slices)
- Choose scatter for correlations between two numeric values
- Default to table if data doesn't suit a chart
- x_axis.field must be a column that exists in the data
- y_axis.field must be a numeric column"#,
        query,
        engine,
        columns.join(", "),
        data,
    );

    let response = call_llm_api(&prompt).await?;

    let cleaned = response.trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();

    serde_json::from_str::<ChartConfig>(cleaned).map_err(|_| {
        // Fallback: return a table config
        LlmError::TranslationFailed("Could not parse chart config".to_string())
    }).or_else(|_| {
        let first_col = columns.first().cloned().unwrap_or_default();
        let second_col = columns.get(1).cloned().unwrap_or_else(|| first_col.clone());
        Ok(ChartConfig {
            chart_type: "table".to_string(),
            title: "Query Results".to_string(),
            x_axis: ChartAxis { field: first_col.clone(), label: first_col.clone() },
            y_axis: ChartAxis { field: second_col.clone(), label: second_col.clone() },
            series: vec![],
            explanation: "Showing data as table".to_string(),
        })
    })
}

/// Explain data in plain English
pub async fn explain_data(
    data: &str,
    columns: &[String],
    query: &str,
) -> Result<String, LlmError> {
    let prompt = format!(
        r#"You are a data analyst. The user asked: "{}"

Here is the query result:
Columns: {}
Data (up to 100 rows):
{}

Write a concise plain-English explanation of what this data shows. Include:
- The main findings and patterns
- Key numbers or statistics
- Any notable outliers or trends
- What this means in business terms

Keep it to 3-5 sentences. Do not include technical jargon or SQL. Write for a non-technical user."#,
        query,
        columns.join(", "),
        data,
    );

    call_llm_api(&prompt).await
}

// ============ Result explanation (structured) ============

/// Structured AI interpretation of a query result set.
#[derive(Debug, Serialize, Deserialize)]
pub struct ResultExplanation {
    pub summary: String,
    #[serde(default)]
    pub key_findings: Vec<String>,
    #[serde(default)]
    pub anomalies: Vec<String>,
    #[serde(default)]
    pub suggested_followups: Vec<String>,
}

/// A compact, model-friendly summary of one column derived on the Rust side so
/// we never ship every raw value to the LLM for wide results.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct ColumnSummary {
    pub name: String,
    /// Loose JSON kind: "number" | "string" | "bool" | "null" | "mixed"
    pub kind: String,
    pub non_null_count: usize,
    pub null_count: usize,
    pub distinct_count: usize,
    /// Numeric stats, only populated when the column has numeric values.
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// A downsampled view of a result set: a row sample plus per-column stats and a
/// total row count. Built on the Rust side and sized by `max_rows` / `max_bytes`.
#[derive(Debug, Serialize, Deserialize)]
pub struct ResultDownsample {
    pub row_count: usize,
    pub sampled_rows: usize,
    pub columns: Vec<ColumnSummary>,
    /// JSON array (string) of the first N rows, capped to `max_bytes`.
    pub sample_json: String,
}

fn json_kind(v: &serde_json::Value) -> &'static str {
    match v {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "bool",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        // Nested arrays/objects are treated as opaque string-ish values.
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => "string",
    }
}

/// Build a downsampled, model-safe view of a result set.
///
/// `rows` is the full result; `max_rows` caps the row sample sent to the model
/// and `max_bytes` caps the serialized sample size (whichever is hit first).
/// Per-column min/max/distinct are computed over the FULL result so stats stay
/// accurate even though only a sample of rows is shipped to the LLM.
pub fn downsample_result(
    rows: &[serde_json::Value],
    max_rows: usize,
    max_bytes: usize,
) -> ResultDownsample {
    let row_count = rows.len();

    // Collect column names in first-seen order across all rows.
    let mut col_names: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for row in rows {
        if let Some(obj) = row.as_object() {
            for k in obj.keys() {
                if seen.insert(k.clone()) {
                    col_names.push(k.clone());
                }
            }
        }
    }

    let mut columns: Vec<ColumnSummary> = Vec::with_capacity(col_names.len());
    for name in &col_names {
        let mut non_null = 0usize;
        let mut nulls = 0usize;
        let mut distinct: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut min: Option<f64> = None;
        let mut max: Option<f64> = None;
        let mut kinds: std::collections::HashSet<&'static str> = std::collections::HashSet::new();

        for row in rows {
            let v = row.get(name).unwrap_or(&serde_json::Value::Null);
            match v {
                serde_json::Value::Null => nulls += 1,
                other => {
                    non_null += 1;
                    kinds.insert(json_kind(other));
                    if let Some(n) = other.as_f64() {
                        min = Some(min.map_or(n, |m| m.min(n)));
                        max = Some(max.map_or(n, |m| m.max(n)));
                    }
                    // Bound distinct tracking so a huge result can't blow memory.
                    if distinct.len() < 10_000 {
                        distinct.insert(other.to_string());
                    }
                }
            }
        }

        let kind = if non_null == 0 {
            "null".to_string()
        } else if kinds.len() == 1 {
            kinds.iter().next().unwrap().to_string()
        } else {
            "mixed".to_string()
        };

        columns.push(ColumnSummary {
            name: name.clone(),
            kind,
            non_null_count: non_null,
            null_count: nulls,
            distinct_count: distinct.len(),
            min,
            max,
        });
    }

    // Build the row sample, capped by both row count and serialized byte size.
    // The byte cap applies to the first row too: a single oversized row (e.g. a
    // huge base64 blob) must not bypass the budget and blow the token limit.
    let mut sample: Vec<&serde_json::Value> = Vec::new();
    let mut bytes = 2usize; // account for the surrounding "[]"
    for row in rows.iter().take(max_rows.max(1)) {
        let serialized = serde_json::to_string(row).unwrap_or_default();
        // First element has no joining comma; subsequent ones add one.
        let additional = if sample.is_empty() {
            serialized.len()
        } else {
            serialized.len() + 1
        };
        if bytes + additional > max_bytes {
            break;
        }
        bytes += additional;
        sample.push(row);
    }

    let sample_json = serde_json::to_string(&sample).unwrap_or_else(|_| "[]".to_string());

    ResultDownsample {
        row_count,
        sampled_rows: sample.len(),
        columns,
        sample_json,
    }
}

/// Explain / interpret a query result set in structured form, with schema KB
/// context and (optionally) a follow-up question. `rows` is the full result the
/// caller has; it is downsampled here for safety using `max_rows` / `max_bytes`.
pub async fn explain_query_result(
    query: &str,
    engine: &str,
    query_language: &str,
    schema_context: &str,
    rows: &[serde_json::Value],
    question: Option<&str>,
    max_rows: usize,
    max_bytes: usize,
) -> Result<ResultExplanation, LlmError> {
    let down = downsample_result(rows, max_rows, max_bytes);

    let columns_desc = down
        .columns
        .iter()
        .map(|c| {
            let mut s = format!("- {} ({})", c.name, c.kind);
            if let (Some(mn), Some(mx)) = (c.min, c.max) {
                s.push_str(&format!(", min={}, max={}", mn, mx));
            }
            s.push_str(&format!(
                ", distinct={}, nulls={}",
                c.distinct_count, c.null_count
            ));
            s
        })
        .collect::<Vec<_>>()
        .join("\n");

    let question_block = match question {
        Some(q) if !q.trim().is_empty() => format!(
            "\nThe user has a specific follow-up question about this result:\n\"{}\"\nAnswer it directly in the summary.\n",
            q.trim()
        ),
        _ => String::new(),
    };

    let schema_block = if schema_context.trim().is_empty() {
        String::new()
    } else {
        format!("\nDatabase schema context:\n{}\n", schema_context)
    };

    let prompt = format!(
        r#"You are a data analyst. Interpret the result of a database query and return STRICT JSON only.

Engine: {engine}
Query language: {query_language}
Query that produced the result:
{query}
{schema_block}
Result overview:
- total rows: {row_count}
- rows sampled below: {sampled}
Columns (stats computed over the FULL result):
{columns_desc}

Sample rows (JSON):
{sample}
{question_block}
Return a JSON object with EXACTLY this structure (no markdown, no prose outside the JSON):
{{
  "summary": "2-4 sentence plain-English interpretation of what this result shows",
  "key_findings": ["specific notable facts, numbers, or patterns"],
  "anomalies": ["outliers, suspicious nulls, unexpected values; empty array if none"],
  "suggested_followups": ["1-4 follow-up queries phrased as natural-language questions the user could ask next, appropriate for {query_language}"]
}}

Rules:
- Base findings only on the data and stats provided; do not invent values.
- Keep arrays concise (max 5 items each).
- Output valid JSON only."#,
        engine = engine,
        query_language = query_language,
        query = query,
        schema_block = schema_block,
        row_count = down.row_count,
        sampled = down.sampled_rows,
        columns_desc = columns_desc,
        sample = down.sample_json,
        question_block = question_block,
    );

    let response = call_llm_api(&prompt).await?;

    let cleaned = response
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();

    match serde_json::from_str::<ResultExplanation>(cleaned) {
        Ok(parsed) => Ok(parsed),
        Err(_) => {
            // Fallback: surface the full raw text as the summary so the user
            // still gets the whole explanation rather than just its first line.
            let summary = if response.trim().is_empty() {
                "Result analysis".to_string()
            } else {
                response.trim().to_string()
            };
            Ok(ResultExplanation {
                summary,
                key_findings: vec![],
                anomalies: vec![],
                suggested_followups: vec![],
            })
        }
    }
}

#[command]
pub async fn generate_sample_queries(table_name: &str, columns: Vec<String>, db_type: &str) -> Result<Vec<String>, String> {
    let columns_str = columns.join(", ");
    let prompt = format!(
        r#"Generate 5 useful sample SQL queries for a {} database table named "{}" with columns: {}

Return only the SQL queries, one per line, no explanations. Include:
1. A basic SELECT query
2. A filtered query with WHERE
3. An aggregation query with GROUP BY
4. A sorted query with ORDER BY
5. A query with LIMIT/pagination"#,
        db_type, table_name, columns_str
    );

    let response = call_llm_api(&prompt).await.map_err(|e| e.to_string())?;

    let queries: Vec<String> = response
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter(|line| line.trim().to_uppercase().starts_with("SELECT") ||
                       line.trim().starts_with("1.") ||
                       line.trim().starts_with("2.") ||
                       line.trim().starts_with("3.") ||
                       line.trim().starts_with("4.") ||
                       line.trim().starts_with("5."))
        .map(|line| {
            line.trim()
                .trim_start_matches(|c: char| c.is_numeric() || c == '.' || c == ' ')
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .collect();

    Ok(queries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_catalog_defaults_and_reasoning_requests_are_compatible() {
        let catalog: serde_json::Value = serde_json::from_str(include_str!("../resources/llm-models.json")).unwrap();
        for provider in catalog["providers"].as_array().unwrap() {
            let id = provider["id"].as_str().unwrap();
            assert_eq!(default_model(id), provider["models"][0].as_str().unwrap_or(""));
        }
        for model in ["gpt-6.1-sol", "gpt-6-luna", "gpt-6-astra", "gpt-5.4", "o3-mini", "gpt-4o"] {
            let config = LlmConfig { provider: "openai".into(), model: model.into(), api_key: String::new(), api_url: None, created_at: String::new(), updated_at: String::new() };
            let body = build_request_body(&config, "SELECT 1");
            assert_eq!(body["model"], model);
            assert_eq!(body["messages"][1]["content"], "SELECT 1");
            assert_eq!(body.get("temperature").is_some(), model == "gpt-4o");
            assert_eq!(build_api_url(&config), "https://api.openai.com/v1/chat/completions");
            assert_eq!(parse_response_text(&config, &json!({"choices":[{"message":{"content":"SELECT 1"}}]})).unwrap(), "SELECT 1");
        }
    }

    #[test]
    fn anthropic_thinking_blocks_are_not_mistaken_for_output() {
        let config = LlmConfig { provider: "anthropic".into(), model: default_model("anthropic"), api_key: String::new(), api_url: None, created_at: String::new(), updated_at: String::new() };
        assert_eq!(parse_response_text(&config, &json!({"content":[{"type":"thinking","thinking":"private reasoning"},{"type":"text","text":"SELECT "},{"type":"text","text":"1"}]})).unwrap(), "SELECT 1");
        assert!(parse_response_text(&config, &json!({"content":[{"type":"thinking","thinking":"reasoning only"}]})).is_err());
    }

    /// Reproduces the user's bug: a Firestore connection produced
    /// `SELECT * FROM "Profiles"`. Root cause was that the engine name
    /// "firestore" fell through to the SQL prompt branch.
    #[test]
    fn firestore_engine_does_not_dispatch_to_sql_dialect() {
        let dialect = QueryDialect::for_engine("firestore");
        assert_eq!(dialect, QueryDialect::Firestore);
        assert!(!dialect.is_sql(), "firestore must not be treated as SQL");
    }

    #[test]
    fn firebase_rtdb_engine_does_not_dispatch_to_sql_dialect() {
        let dialect = QueryDialect::for_engine("firebase_rtdb");
        assert_eq!(dialect, QueryDialect::FirebaseRtdb);
        assert!(!dialect.is_sql());
    }

    #[test]
    fn known_sql_engines_still_use_sql_dialect() {
        for e in ["postgres", "mysql", "mariadb", "sqlite", "mssql", ""] {
            assert!(
                QueryDialect::for_engine(e).is_sql(),
                "engine {} should be SQL",
                e
            );
        }
    }

    #[test]
    fn firestore_prompt_does_not_ask_for_sql() {
        let prompt = build_translation_prompt(
            "firestore",
            &QueryDialect::Firestore,
            "list all profiles",
            "schema",
            &["Profiles".to_string()],
        );
        assert!(
            !prompt.to_uppercase().contains("SELECT *"),
            "Firestore prompt must not contain SQL examples"
        );
        assert!(
            prompt.contains("DO NOT generate SQL"),
            "Firestore prompt should explicitly forbid SQL"
        );
        assert!(prompt.contains("Profiles"), "must include collection names");
    }

    #[test]
    fn firebase_rtdb_prompt_does_not_ask_for_sql() {
        let prompt = build_translation_prompt(
            "firebase_rtdb",
            &QueryDialect::FirebaseRtdb,
            "list all profiles",
            "schema",
            &["profiles".to_string()],
        );
        assert!(prompt.contains("DO NOT generate SQL"));
        assert!(prompt.contains("/profiles"));
    }

    #[test]
    fn downsample_caps_rows_and_computes_stats() {
        // 100 rows, two columns: numeric `n` and categorical `cat`.
        let rows: Vec<serde_json::Value> = (0..100)
            .map(|i| {
                serde_json::json!({
                    "n": i,
                    "cat": if i % 2 == 0 { "even" } else { "odd" },
                })
            })
            .collect();

        // Cap to 10 rows, generous byte budget so the row cap is what bites.
        let down = downsample_result(&rows, 10, 64 * 1024);

        assert_eq!(down.row_count, 100, "row_count is the FULL count");
        assert_eq!(down.sampled_rows, 10, "sample is capped at max_rows");

        let sample: Vec<serde_json::Value> =
            serde_json::from_str(&down.sample_json).unwrap();
        assert_eq!(sample.len(), 10, "sample_json honors the row cap");

        let n_col = down.columns.iter().find(|c| c.name == "n").unwrap();
        assert_eq!(n_col.kind, "number");
        assert_eq!(n_col.min, Some(0.0), "min over full result");
        assert_eq!(n_col.max, Some(99.0), "max over full result");
        assert_eq!(n_col.distinct_count, 100);
        assert_eq!(n_col.null_count, 0);

        let cat_col = down.columns.iter().find(|c| c.name == "cat").unwrap();
        assert_eq!(cat_col.kind, "string");
        assert_eq!(cat_col.distinct_count, 2, "only 'even'/'odd'");
    }

    #[test]
    fn downsample_byte_cap_bites_before_row_cap() {
        // Wide rows so the byte budget is exhausted before max_rows.
        let big_value = "x".repeat(500);
        let rows: Vec<serde_json::Value> = (0..50)
            .map(|i| serde_json::json!({ "id": i, "blob": big_value }))
            .collect();

        // ~1 KB budget against 50 rows of ~500 bytes each.
        let down = downsample_result(&rows, 50, 1024);

        assert_eq!(down.row_count, 50);
        assert!(
            down.sampled_rows >= 1 && down.sampled_rows < 50,
            "byte cap should truncate the sample (got {})",
            down.sampled_rows
        );
        assert!(
            down.sample_json.len() <= 1024 + 600,
            "sample stays roughly within the byte budget"
        );
    }

    #[test]
    fn downsample_oversized_first_row_respects_byte_cap() {
        // A single row larger than the byte budget must not be force-included;
        // column stats still cover the full result.
        let huge = "x".repeat(20_000);
        let rows = vec![
            serde_json::json!({ "blob": huge }),
            serde_json::json!({ "blob": "small" }),
        ];
        let down = downsample_result(&rows, 10, 8192);
        assert_eq!(down.row_count, 2, "stats still see every row");
        assert_eq!(down.sampled_rows, 0, "oversized first row is not shipped");
        assert!(down.sample_json.len() <= 8192);
    }

    #[test]
    fn downsample_handles_nulls_and_mixed_kinds() {
        let rows = vec![
            serde_json::json!({ "v": 1 }),
            serde_json::json!({ "v": serde_json::Value::Null }),
            serde_json::json!({ "v": "text" }),
        ];
        let down = downsample_result(&rows, 10, 8192);
        let v = &down.columns[0];
        assert_eq!(v.kind, "mixed", "number + string => mixed");
        assert_eq!(v.null_count, 1);
        assert_eq!(v.non_null_count, 2);
    }

    #[test]
    fn sql_prompt_still_built_for_postgres() {
        let prompt = build_translation_prompt(
            "postgres",
            &QueryDialect::Sql,
            "list all profiles",
            "schema",
            &["Profiles".to_string()],
        );
        assert!(prompt.contains("SQL queries"));
    }
}
