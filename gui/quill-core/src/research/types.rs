//! The records the engine passes around: search hits, crawled pages, the query
//! plan, and the structured replies of the Scout and Oracle personas
//! (`utilis/pydanticModels.py`).

use serde_json::{json, Map, Value};

use super::text::str_of;

/// One search hit, `{title, url, snippet}`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

impl SearchHit {
    pub(crate) fn from_value(value: &Value) -> Option<Self> {
        Some(Self {
            title: str_of(value, "title")?.to_string(),
            url: str_of(value, "url")?.to_string(),
            snippet: str_of(value, "snippet").unwrap_or_default().to_string(),
        })
    }

    pub fn to_value(&self) -> Value {
        json!({"title": self.title, "url": self.url, "snippet": self.snippet})
    }
}

/// What the scholarly lane knows about a paper that a plain page does not.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Scholarly {
    pub doi: String,
    pub year: Option<i64>,
    pub venue: String,
}

/// A crawled page with its text: the dicts `ResearchEngine.last_pages` holds.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Page {
    pub level: i64,
    pub query: String,
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub text: String,
    pub is_pdf: bool,
    pub ocr: bool,
    pub ocr_error: String,
    pub content_type: String,
    /// Set by the scholarly lane only.
    pub scholarly: Option<Scholarly>,
}

impl Page {
    /// The page as the Python dict, text included.
    pub fn to_value(&self) -> Value {
        let mut page = json!({
            "level": self.level,
            "query": self.query,
            "title": self.title,
            "url": self.url,
            "snippet": self.snippet,
            "text": self.text,
            "is_pdf": self.is_pdf,
            "ocr": self.ocr,
            "ocr_error": self.ocr_error,
            "content_type": self.content_type,
        });
        if let (Some(scholarly), Some(map)) = (&self.scholarly, page.as_object_mut()) {
            map.insert("doi".into(), json!(scholarly.doi));
            map.insert("year".into(), json!(scholarly.year));
            map.insert("venue".into(), json!(scholarly.venue));
        }
        page
    }

    /// The row the run payload keeps for the page: no text, its length instead.
    pub(crate) fn summary_row(&self) -> Value {
        json!({
            "level": self.level,
            "query": self.query,
            "title": self.title,
            "url": self.url,
            "snippet": self.snippet,
            "chars": self.text.chars().count(),
            "is_pdf": self.is_pdf,
            "ocr": self.ocr,
            "ocr_error": self.ocr_error,
            "content_type": self.content_type,
        })
    }
}

/// `ResearchStrategy`: one query, what it should establish, and deeper queries.
#[derive(Debug, Clone, PartialEq)]
pub struct Strategy {
    pub level: i64,
    pub query: String,
    pub goal: String,
    pub sub_queries: Vec<Strategy>,
}

impl Default for Strategy {
    fn default() -> Self {
        Self {
            level: 1,
            query: String::new(),
            goal: String::new(),
            sub_queries: Vec::new(),
        }
    }
}

/// A pydantic `int`: an integer, a whole float or a numeric string.
fn int_of(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.fract() == 0.0 && f.abs() < 9e15)
                .map(|f| f as i64)
        }),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

impl Strategy {
    /// `ResearchStrategy.model_validate`; `None` when pydantic would refuse it.
    fn from_value(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        let text = |key: &str| match map.get(key) {
            None => Some(String::new()),
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => None,
        };
        let sub_queries = match map.get("sub_queries") {
            None => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(Self::from_value)
                .collect::<Option<Vec<_>>>()?,
            Some(_) => return None,
        };
        Some(Self {
            level: match map.get("level") {
                None => 1,
                Some(v) => int_of(v)?,
            },
            query: text("query")?,
            goal: text("goal")?,
            sub_queries,
        })
    }

    pub fn to_value(&self) -> Value {
        json!({
            "level": self.level,
            "query": self.query,
            "goal": self.goal,
            "sub_queries": self.sub_queries.iter().map(Self::to_value).collect::<Vec<_>>(),
        })
    }
}

/// `ResearchPlan`: the strategies a run crawls, in order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Plan {
    pub strategies: Vec<Strategy>,
}

impl Plan {
    /// `ResearchPlan.model_validate(parsed)`; `None` when the reply holds no
    /// valid `strategies` list.
    pub(crate) fn from_reply(parsed: &Map<String, Value>) -> Option<Self> {
        let strategies = parsed.get("strategies")?.as_array()?;
        Some(Self {
            strategies: strategies
                .iter()
                .map(Strategy::from_value)
                .collect::<Option<Vec<_>>>()?,
        })
    }

    pub fn to_value(&self) -> Value {
        json!({"strategies": self.strategies.iter().map(Strategy::to_value).collect::<Vec<_>>()})
    }
}

/// `ScoutReport`: is the research enough, or what to ask the reader.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ScoutReport {
    pub status: String,
    pub summary: String,
    pub questionnaire: Vec<String>,
}

/// A pydantic `list[str]` field: absent is empty, anything but strings is invalid.
fn strings_of(map: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    match map.get(key) {
        None => Some(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_string))
            .collect(),
        Some(_) => None,
    }
}

/// A pydantic `str` field with a default.
fn string_of(map: &Map<String, Value>, key: &str, default: &str) -> Option<String> {
    match map.get(key) {
        None => Some(default.to_string()),
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => None,
    }
}

impl ScoutReport {
    /// `ScoutReport(**json.loads(reply))`, or `ScoutReport(summary=reply)` when the
    /// reply is not a valid report.
    pub(crate) fn from_reply(reply: &str) -> Self {
        super::text::parse_json_like(reply)
            .and_then(|map| {
                Some(Self {
                    status: string_of(&map, "status", "done")?,
                    summary: string_of(&map, "summary", "")?,
                    questionnaire: strings_of(&map, "questionnaire")?,
                })
            })
            .unwrap_or_else(|| Self {
                status: "done".into(),
                summary: reply.to_string(),
                questionnaire: Vec::new(),
            })
    }
}

/// `OracleDecision`: what to search next, or that the research is done.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OracleDecision {
    pub thoughts: String,
    /// `continue_research`, `ask_user` or `done`.
    pub decision: String,
    pub next_queries: Vec<String>,
    pub confidence: f64,
}

impl OracleDecision {
    /// `OracleDecision(**json.loads(reply))`, or `OracleDecision(thoughts=reply)`
    /// (no queries) when the reply is not a valid decision.
    pub(crate) fn from_reply(reply: &str) -> Self {
        super::text::parse_json_like(reply)
            .and_then(|map| {
                let confidence = match map.get("confidence") {
                    None => 0.5,
                    Some(Value::Number(n)) => n.as_f64()?,
                    Some(Value::String(s)) => s.trim().parse::<f64>().ok()?,
                    Some(_) => return None,
                };
                Some(Self {
                    thoughts: string_of(&map, "thoughts", "")?,
                    decision: string_of(&map, "decision", "done")?,
                    next_queries: strings_of(&map, "next_queries")?,
                    confidence,
                })
            })
            .unwrap_or_else(|| Self {
                thoughts: reply.to_string(),
                decision: "done".into(),
                next_queries: Vec::new(),
                confidence: 0.5,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_validate_like_pydantic() {
        let ok = serde_json::from_str::<Map<String, Value>>(
            r#"{"strategies":[{"level":"2","query":"a","sub_queries":[{"query":"b"}]}]}"#,
        )
        .unwrap();
        let plan = Plan::from_reply(&ok).unwrap();
        assert_eq!(plan.strategies[0].level, 2);
        assert_eq!(plan.strategies[0].sub_queries[0].level, 1);
        let bad = serde_json::from_str::<Map<String, Value>>(r#"{"strategies":[{"query":null}]}"#)
            .unwrap();
        assert!(Plan::from_reply(&bad).is_none());
        let missing = serde_json::from_str::<Map<String, Value>>(r#"{"x":1}"#).unwrap();
        assert!(Plan::from_reply(&missing).is_none());
    }

    #[test]
    fn scout_and_oracle_fall_back_on_invalid_replies() {
        let scout =
            ScoutReport::from_reply(r#"{"status":"needs_user_input","questionnaire":["Q?"]}"#);
        assert_eq!(scout.status, "needs_user_input");
        assert_eq!(scout.questionnaire, ["Q?"]);
        let prose = ScoutReport::from_reply("I think it is fine");
        assert_eq!(prose.status, "done");
        assert_eq!(prose.summary, "I think it is fine");
        let wrong = ScoutReport::from_reply(r#"{"questionnaire":[1]}"#);
        assert_eq!(wrong.summary, r#"{"questionnaire":[1]}"#);
        let oracle = OracleDecision::from_reply(
            r#"{"next_queries":["a","b"],"decision":"continue_research"}"#,
        );
        assert_eq!(oracle.next_queries, ["a", "b"]);
        assert!(OracleDecision::from_reply("no json")
            .next_queries
            .is_empty());
        assert!(OracleDecision::from_reply(r#"{"next_queries":[3]}"#)
            .next_queries
            .is_empty());
    }
}
