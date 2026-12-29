//! Settings, Usage: a port of `UsagePanel.jsx` over `quill_core::usage::stats`.

use quill_core::settings::SettingsPatch;
use rune::{El, col, el, row, text};
use serde_json::{Value, json};

use crate::app::App;
use crate::settings::{patch, section, toggle_row};
use crate::theme::Theme;
use crate::ui;

/// `MODEL_PRICING`: list price, USD per million tokens (input, output).
const PRICING: [(&str, f64, f64); 8] = [
    ("openai/gpt-oss-120b", 0.15, 0.60),
    ("openai/gpt-oss-20b", 0.10, 0.50),
    ("openai/gpt-4o-mini", 0.15, 0.60),
    ("gpt-4o-mini", 0.15, 0.60),
    ("gpt-4o", 2.50, 10.00),
    ("deepseek-chat", 0.27, 1.10),
    ("mistral-small-latest", 0.20, 0.60),
    ("openai/gpt-4o", 2.50, 10.00),
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub model: String,
    pub prompt: f64,
    pub completion: f64,
    pub total: f64,
    pub calls: f64,
    pub estimated_calls: f64,
}

fn number(v: &Value) -> f64 {
    let n = match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) if s.trim().is_empty() => 0.0,
        Value::String(s) => s.trim().parse().unwrap_or(0.0),
        Value::Bool(b) => f64::from(u8::from(*b)),
        _ => 0.0,
    };
    if n.is_finite() { n } else { 0.0 }
}

fn normalise(model: &str, value: &Value) -> Row {
    let model = model.to_string();
    match value {
        Value::Number(_) => {
            let total = number(value);
            Row { model, total, calls: if total != 0.0 { 1.0 } else { 0.0 }, ..Row::default() }
        }
        Value::Object(_) => Row {
            model,
            prompt: number(&value["prompt"]),
            completion: number(&value["completion"]),
            total: number(&value["total"]),
            calls: number(&value["calls"]),
            estimated_calls: number(&value["estimated_calls"]),
        },
        _ => Row { model, ..Row::default() },
    }
}

pub fn rows(usage: &Value) -> Vec<Row> {
    let mut rows: Vec<Row> =
        usage["models"].as_object().map(|m| m.iter().map(|(k, v)| normalise(k, v)).collect()).unwrap_or_default();
    rows.sort_by(|a, b| b.total.total_cmp(&a.total));
    rows
}

pub fn totals(usage: &Value, rows: &[Row]) -> Row {
    let raw = &usage["totals"];
    if raw.is_object() {
        return normalise("", raw);
    }
    rows.iter().fold(Row::default(), |sum, r| Row {
        model: String::new(),
        prompt: sum.prompt + r.prompt,
        completion: sum.completion + r.completion,
        total: sum.total + r.total,
        calls: sum.calls + r.calls,
        estimated_calls: sum.estimated_calls + r.estimated_calls,
    })
}

fn pricing(model: &str) -> Option<(f64, f64)> {
    PRICING.iter().find(|(m, _, _)| *m == model).map(|&(_, i, o)| (i, o))
}

pub fn cost(row: &Row) -> Option<f64> {
    pricing(&row.model).map(|(i, o)| row.prompt / 1_000_000.0 * i + row.completion / 1_000_000.0 * o)
}

/// `formatCost`.
pub fn format_cost(value: Option<f64>) -> String {
    match value {
        None => "—".into(),
        Some(0.0) => "$0.00".into(),
        Some(v) if v < 0.01 => format!("${v:.4}"),
        Some(v) => format!("${v:.2}"),
    }
}

/// `Number.prototype.toLocaleString()` in en-US: grouped, at most three decimals.
pub fn grouped(n: f64) -> String {
    let fixed = format!("{:.3}", n.abs());
    let (int, frac) = fixed.split_once('.').unwrap_or((&fixed, ""));
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    let frac = frac.trim_end_matches('0');
    let sign = if n < 0.0 && (int != "0" || !frac.is_empty()) { "-" } else { "" };
    if frac.is_empty() { format!("{sign}{out}") } else { format!("{sign}{out}.{frac}") }
}

pub fn load(app: &mut App) {
    app.run(|ctx| {
        let fetched = ctx.block(quill_core::usage::stats(&ctx.pool));
        Box::new(move |app: &mut App| {
            let empty = json!({"date": "", "limit": 0, "models": {}, "totals": {}, "history": []});
            app.settings.usage = Some(fetched.ok().filter(Value::is_object).unwrap_or(empty));
        })
    });
}

fn stat(t: &Theme, key: &str, label: &str, value: String, note: String, extra: Option<El>) -> El {
    let mut c = col()
        .key(key)
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .gap(4.0)
        .padding(12.0)
        .radius(3.0)
        .border(1.0, t.border)
        .child(text(label.to_string()).font(ui::SMALL).color(t.text3))
        .child(text(value).font(if key == "usage-split" { ui::LABEL } else { ui::STAT }).color(t.text1).truncate());
    if let Some(extra) = extra {
        c = c.child(extra);
    }
    c.child(text(note).font(ui::SMALL).color(t.text3).wrap())
}

fn bars(t: &Theme, items: Vec<(String, f64)>) -> El {
    let peak = items.iter().map(|(_, v)| *v).fold(0.0, f64::max).max(1.0);
    let mut c = col().key("usage-chart").w_full().gap(6.0);
    for (label, value) in items {
        c = c.child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(text(label).font(ui::SMALL).color(t.text2).w(180.0).truncate())
                .child(
                    row()
                        .grow(1.0)
                        .h(10.0)
                        .radius(2.0)
                        .fill(t.active)
                        .child(el().h_full().w_frac((value / peak) as f32).radius(2.0).fill(t.text2)),
                )
                .child(text(grouped(value)).font(ui::MONO).color(t.text3).w(90.0)),
        );
    }
    c
}

fn table_row(t: &Theme, cells: [String; 6], price: Option<String>, strong: bool) -> El {
    let color = if strong { t.text1 } else { t.text2 };
    let mut r = row().w_full().gap(8.0).py(6.0).center_y().border_sides([0.0, 0.0, 1.0, 0.0], t.border);
    for (i, cell) in cells.into_iter().enumerate() {
        let cell = text(cell).font(if i == 0 { ui::SMALL } else { ui::MONO }).color(color).truncate();
        r = r.child(match i {
            0 => cell.grow(1.0).min_w(0.0),
            5 => {
                let mut c = col().w(150.0).gap(2.0).child(cell);
                if let Some(price) = &price {
                    c = c.child(text(price.clone()).font(ui::SMALL).color(t.text3).truncate());
                }
                c
            }
            _ => cell.w(86.0),
        });
    }
    r
}

pub fn tab(app: &App) -> El {
    let t = &app.theme;
    let Some(usage) = &app.settings.usage else {
        return text(t!("usage.loading_usage")).key("usage-loading").font(ui::BODY).color(t.text3);
    };
    let models = rows(usage);
    let totals = totals(usage, &models);
    let known: Vec<f64> = models.iter().filter_map(cost).collect();
    let estimated = (!known.is_empty()).then(|| known.iter().sum::<f64>());
    let limit = number(&usage["limit"]).max(0.0);
    let share = if limit > 0.0 { (totals.total / limit).min(1.0) } else { 0.0 };
    let history = usage["history"].as_array().cloned().unwrap_or_default();
    let active_days = history.iter().filter(|d| number(&d["total"]) > 0.0).count() as f64;
    let date = usage["date"].as_str().unwrap_or_default();

    let bar = row().h(6.0).w_full().radius(3.0).fill(t.active).child(
        el().h_full()
            .w_frac(share.max(if totals.total > 0.0 { 0.02 } else { 0.0 }) as f32)
            .radius(3.0)
            .fill(if share > 0.75 { t.danger } else { t.publish }),
    );
    let today = row()
        .key("usage-summary")
        .w_full()
        .gap(10.0)
        .child(stat(
            t,
            "usage-total",
            t!("usage.total_tokens"),
            grouped(totals.total),
            if date.is_empty() { t!("usage.no_calls_yet").into() } else { date.to_string() },
            None,
        ))
        .child(stat(
            t,
            "usage-split",
            t!("usage.prompt_completion"),
            format!("{} / {}", grouped(totals.prompt), grouped(totals.completion)),
            tp!("usage.calls", totals.calls),
            None,
        ))
        .child(stat(
            t,
            "usage-cost",
            t!("usage.estimated_cost"),
            format_cost(estimated),
            if known.is_empty() {
                t!("usage.no_list_price_for_these")
            } else {
                t!("usage.list_rates_not_billed_amounts")
            }
            .into(),
            None,
        ))
        .child(stat(
            t,
            "usage-limit",
            t!("usage.daily_limit"),
            if limit > 0.0 { format!("{}%", (share * 100.0).round()) } else { "—".into() },
            if limit > 0.0 { tp!("usage.tokens", limit) } else { t!("usage.no_limit_configured").into() },
            Some(bar),
        ));

    let mut note = if date.is_empty() { t!("usage.today").to_string() } else { format!("Today, {date}") };
    if active_days > 0.0 {
        note += &t!("usage.active_days", days = tp!("usage.days", active_days));
    }
    if totals.estimated_calls > 0.0 {
        note += &t!("usage.estimated", calls = tp!("usage.estimated_calls", totals.estimated_calls));
    }
    let history_mode = app.settings.usage_history;
    let actions = row()
        .gap(4.0)
        .child(ui::toggle(
            t,
            "usage-by-model",
            t!("usage.by_model"),
            t!("usage.usage_by_model"),
            !history_mode,
            |app, _| app.settings.usage_history = false,
        ))
        .child(ui::toggle(
            t,
            "usage-14-days",
            t!("usage.14_days"),
            t!("usage.usage_over_14_days"),
            history_mode,
            |app, _| app.settings.usage_history = true,
        ))
        .child(ui::button(t, "usage-refresh", t!("usage.refresh"), |app, _| {
            app.settings.usage = None;
            load(app);
        }));
    let mut by_model = col().w_full().gap(10.0).child(
        row().w_full().justify_between().center_y().child(text(note).font(ui::SMALL).color(t.text3)).child(actions),
    );
    if models.is_empty() {
        by_model = by_model.child(
            col()
                .key("usage-empty")
                .w_full()
                .padding(20.0)
                .gap(6.0)
                .center()
                .radius(3.0)
                .border(1.0, t.border)
                .child(text(t!("usage.no_token_usage_yet")).font(ui::LABEL).color(t.text1))
                .child(text(t!("usage.ask_the_assistant_or_run")).font(ui::BODY).color(t.text3)),
        );
    } else {
        by_model = by_model.child(if history_mode {
            bars(
                t,
                history
                    .iter()
                    .map(|d| (d["date"].as_str().unwrap_or_default().to_string(), number(&d["total"])))
                    .collect(),
            )
        } else {
            bars(t, models.iter().map(|r| (r.model.clone(), r.total)).collect())
        });
        let mut table = col()
            .key("usage-list")
            .label(t!("usage.full_token_breakdown_by_model"))
            .w_full()
            .child(text(t!("usage.full_breakdown")).font(ui::LABEL).color(t.text1).pb(4.0))
            .child(table_row(
                t,
                [
                    t!("usage.model"),
                    t!("usage.calls"),
                    t!("usage.prompt"),
                    t!("usage.completion"),
                    t!("usage.total"),
                    t!("usage.cost"),
                ]
                .map(String::from),
                None,
                false,
            ));
        for r in &models {
            let price = pricing(&r.model).map(|(i, o)| t!("usage.rate", input = i, output = o));
            table = table.child(table_row(
                t,
                [
                    r.model.clone(),
                    format!("{}{}", grouped(r.calls), if r.estimated_calls > 0.0 { "*" } else { "" }),
                    grouped(r.prompt),
                    grouped(r.completion),
                    grouped(r.total),
                    format_cost(cost(r)),
                ],
                price,
                false,
            ));
        }
        table = table.child(table_row(
            t,
            [
                t!("usage.all_models").into(),
                grouped(totals.calls),
                grouped(totals.prompt),
                grouped(totals.completion),
                grouped(totals.total),
                format_cost(estimated),
            ],
            None,
            true,
        ));
        by_model = by_model.child(table);
    }

    let saving = app.settings.settings.as_ref().is_some_and(|s| s.token_saving);
    let saving = col()
        .w_full()
        .gap(4.0)
        .child(toggle_row(t, "token-saving", t!("usage.spend_less_on_every_turn"), saving, move |app| {
            patch(app, SettingsPatch { token_saving: Some(!saving), ..Default::default() })
        }))
        .child(text(t!("usage.sends_a_shorter_draft_caps")).font(ui::SMALL).color(t.text3).px(12.0).wrap());

    col()
        .key("usage")
        .w_full()
        .gap(28.0)
        .child(section(t, t!("usage.today"), today))
        .child(section(t, t!("usage.usage_by_model"), by_model))
        .child(section(t, t!("usage.token_saving_mode"), saving))
        .child(text(t!("usage.prompt_completion_are_split_as")).font(ui::SMALL).color(t.text3).wrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usage_report_reads_as_the_web_panel_shows_it() {
        let usage = json!({
            "date": "2026-12-19",
            "limit": 200000,
            "models": {
                "gpt-4o": {"prompt": 12000, "completion": 3400, "total": 15400, "calls": 4},
                "local-llama": {"prompt": "900", "completion": 100, "total": 1000, "calls": 2, "estimated_calls": 2},
                "legacy": 250
            },
            "history": [{"date": "2026-12-18", "total": 0}, {"date": "2026-12-19", "total": 16650}]
        });
        let models = rows(&usage);
        assert_eq!(models.iter().map(|r| r.model.as_str()).collect::<Vec<_>>(), ["gpt-4o", "local-llama", "legacy"]);
        assert_eq!(models[2], Row { model: "legacy".into(), total: 250.0, calls: 1.0, ..Row::default() });
        let sum = totals(&usage, &models);
        assert_eq!((sum.prompt, sum.completion, sum.total, sum.calls), (12900.0, 3500.0, 16650.0, 7.0));
        assert_eq!(format_cost(cost(&models[0])), "$0.06");
        assert_eq!(format_cost(cost(&models[1])), "—");
        assert_eq!(format_cost(Some(0.0004)), "$0.0004");
        assert_eq!(format_cost(Some(0.0)), "$0.00");
        assert_eq!(grouped(16650.0), "16,650");
        assert_eq!(grouped(1234567.25), "1,234,567.25");
        assert_eq!(grouped(0.0), "0");
        let reported = json!({"models": {}, "totals": {"total": 5, "calls": "1"}});
        assert_eq!(totals(&reported, &[]).calls, 1.0);
    }
}
