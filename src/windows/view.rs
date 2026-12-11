use crate::schedule::local_datetime;
use serde_json::Value;

const PERIODS: [(u64, &str); 2] = [(300, "5시간"), (10080, "7일")];

#[derive(Clone, Copy)]
pub(super) struct Display {
    pub left: bool,
    pub panel: usize,
    pub layout: usize,
}

impl Display {
    pub fn load(value: &Value) -> Self {
        Self {
            left: value["position"] == "left",
            panel: ["inline", "stacked", "rings"]
                .iter()
                .position(|key| value["panel"] == *key)
                .unwrap_or(0),
            layout: ["auto", "list", "meters", "columns", "cards"]
                .iter()
                .position(|key| value["layout"] == *key)
                .unwrap_or(2),
        }
    }

    pub fn save(&self) -> io::Result<()> {
        let dir = crate::schedule::config_dir();
        std::fs::create_dir_all(&dir)?;
        let data = serde_json::json!({
            "position": if self.left { "left" } else { "right" },
            "panel": (["inline", "stacked", "rings"][self.panel]),
            "layout": (["auto", "list", "meters", "columns", "cards"][self.layout]),
        });
        crate::common::atomic(
            &dir.join("display.json"),
            &serde_json::to_vec(&data)?,
            0o600,
        )
    }
}

use std::io;

fn period(data: &Value, minutes: u64) -> Option<&Value> {
    data["windows"]
        .as_array()?
        .iter()
        .find(|row| row["minutes"].as_u64() == Some(minutes))
}

#[derive(Debug, PartialEq)]
pub(super) struct PanelService {
    pub values: [Option<f64>; 2],
    pub stale: [bool; 2],
    pub flags: String,
}

impl PanelService {
    pub fn new(data: &Value, now: f64) -> Self {
        let periods = PERIODS.map(|(minutes, _)| period(data, minutes));
        let values = periods.map(|row| available_percent(row?, now));
        Self {
            values,
            stale: std::array::from_fn(|index| {
                values[index].is_some() && periods[index].is_some_and(|row| stale(row, data, now))
            }),
            flags: model_flags(data, now, values[1]),
        }
    }
}

fn model_flags(data: &Value, now: f64, weekly: Option<f64>) -> String {
    let Some(weekly) = weekly else {
        return String::new();
    };
    data["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| {
            row["minutes"] == 10080
                && row["percent"]
                    .as_f64()
                    .is_some_and(|percent| percent > weekly)
                && available_percent(row, now).is_some()
        })
        .filter_map(|row| row["name"].as_str()?.chars().next())
        .take(4)
        .flat_map(char::to_uppercase)
        .collect()
}

fn available_percent(row: &Value, now: f64) -> Option<f64> {
    if row["resets"].as_f64().is_some_and(|reset| reset <= now) {
        return None;
    }
    row["percent"].as_f64()
}

pub(super) fn percent_text(percent: f64) -> String {
    if percent > 0.0 && percent < 0.1 {
        "<0.1%".into()
    } else {
        format!("{}%", (percent * 10.0).round() / 10.0)
    }
}

fn stale(row: &Value, data: &Value, now: f64) -> bool {
    row["received"]
        .as_f64()
        .or_else(|| data["received"].as_f64())
        .is_some_and(|at| now - at >= 1800.0)
}

fn reading(row: &Value, data: &Value, now: f64) -> Option<String> {
    let mut text = percent_text(available_percent(row, now)?);
    if stale(row, data, now) {
        text.push('*');
    }
    Some(text)
}

pub(super) const SERVICES: [(&str, &str); 2] = [("claude", "Claude"), ("codex", "Codex")];

#[derive(Debug, PartialEq)]
pub(super) struct DetailRow {
    pub name: String,
    pub amount: String,
    pub value: Option<f64>,
    pub note: String,
    pub model: bool,
}

#[derive(Debug, PartialEq)]
pub(super) struct DetailService {
    pub name: &'static str,
    pub status: String,
    pub rows: Vec<DetailRow>,
    pub periods: [Option<f64>; 2],
    pub stale: bool,
}

pub(super) fn local_label(at: f64, now: f64) -> Option<String> {
    let at = local_datetime(at as i64)?;
    let today = local_datetime(now as i64).is_some_and(|now| at.date() == now.date());
    Some(if today {
        format!("오늘 {}", at.format("%H:%M"))
    } else {
        at.format("%m/%d %H:%M").to_string()
    })
}

fn duration(minutes: u64) -> String {
    match minutes {
        10080 => "7일".into(),
        minutes if minutes.is_multiple_of(1440) => format!("{}일", minutes / 1440),
        minutes if minutes.is_multiple_of(60) => format!("{}시간", minutes / 60),
        minutes => format!("{minutes}분"),
    }
}

impl DetailService {
    pub fn new(name: &'static str, data: &Value, now: f64) -> Self {
        let windows = data["windows"].as_array().map_or(&[][..], Vec::as_slice);
        let models = data["models"].as_array().map_or(&[][..], Vec::as_slice);
        let valid: Vec<_> = windows
            .iter()
            .filter(|row| available_percent(row, now).is_some())
            .collect();
        let stale_count = valid.iter().filter(|row| stale(row, data, now)).count();
        let state = match data["status"].as_str() {
            None | Some("loading") => "조회 중",
            Some("waiting") => "첫 Claude Code 응답 대기",
            Some("ok") if windows.is_empty() => "한도 정보 미제공",
            Some("ok") if valid.is_empty() => "초기화 후 새 값 대기",
            Some("ok") if stale_count == valid.len() => "오래된 기록",
            Some("ok") if stale_count != 0 => "일부 오래된 기록",
            Some("ok") => "정상",
            Some("unavailable") => "한도 정보 미제공",
            Some("login") => "로그인 필요",
            Some("missing") => "CLI 미설치",
            Some("timeout") => "조회 시간 초과",
            _ => "조회 실패",
        };
        let status = data["received"]
            .as_f64()
            .and_then(|at| local_label(at, now))
            .map_or_else(|| state.into(), |at| format!("{state} · {at} 수신"));
        let mut minutes = PERIODS.map(|(minutes, _)| minutes).to_vec();
        for extra in windows
            .iter()
            .chain(models)
            .filter_map(|row| row["minutes"].as_u64())
        {
            if !minutes.contains(&extra) {
                minutes.push(extra);
            }
        }
        let reset = |row: &Value| {
            row["resets"]
                .as_f64()
                .and_then(|at| local_label(at, now))
                .map_or_else(|| "초기화 —".into(), |at| format!("{at} 초기화"))
        };
        let mut rows = Vec::new();
        for minutes in minutes {
            let base = period(data, minutes).unwrap_or(&Value::Null);
            let value = available_percent(base, now);
            rows.push(DetailRow {
                name: duration(minutes),
                amount: reading(base, data, now).unwrap_or_else(|| "—".into()),
                value,
                note: if value.is_some() {
                    reset(base)
                } else if base["resets"].as_f64().is_some_and(|at| at <= now) {
                    "초기화 후 새 값 대기".into()
                } else if windows.is_empty() {
                    String::new()
                } else {
                    "한도 미제공".into()
                },
                model: false,
            });
            for model in models.iter().filter(|row| row["minutes"] == minutes) {
                let (Some(name), Some(value), Some(amount)) = (
                    model["name"].as_str(),
                    available_percent(model, now),
                    reading(model, data, now),
                ) else {
                    continue;
                };
                let note = match (
                    model["share"].as_f64(),
                    base["resets"].as_f64(),
                    model["resets"].as_f64(),
                ) {
                    (Some(share), Some(base), Some(model)) if (base - model).abs() < 60.0 => {
                        format!("{} 한도의 {}", duration(minutes), percent_text(share))
                    }
                    _ => reset(model),
                };
                rows.push(DetailRow {
                    name: name.into(),
                    amount,
                    value: Some(value),
                    note,
                    model: true,
                });
            }
        }
        Self {
            name,
            status,
            rows,
            stale: stale_count != 0,
            periods: PERIODS.map(|(minutes, _)| available_percent(period(data, minutes)?, now)),
        }
    }
}

pub(super) fn schedule(state: &Value, name: &str) -> Vec<String> {
    let time = |entry: &Value, key: &str| {
        let at = local_datetime(entry[key].as_i64()?)?;
        let model = entry["model"].as_str().unwrap_or("자동");
        let step = match (entry["ordinal"].as_u64(), entry["total"].as_u64()) {
            (Some(ordinal), Some(total)) if total > 1 => format!(" · {ordinal}/{total}회"),
            _ => String::new(),
        };
        Some(format!("{}{step} · {model}", at.format("%m/%d %H:%M")))
    };
    let status = match state["status"].as_str() {
        Some("off") => "꺼짐",
        Some("running") => "호출 중",
        Some("consent_required") => "일시 중지 · 예약 설정에서 약관 안내에 동의해.",
        Some("error") => "예약 설정이나 기록을 읽을 수 없어.",
        _ => "다음 예약 확인 중",
    };
    let mut rows =
        vec![time(state, "next").map_or_else(|| status.into(), |text| format!("다음 {text}"))];
    let last = &state["last"];
    if let Some(text) = time(last, "time") {
        let result = if state["status"] == "running" {
            "호출 중".into()
        } else {
            match last["status"].as_str() {
                Some("ok") => "성공".into(),
                Some("missing") => format!("{name} CLI 미설치"),
                Some("timeout") => "응답 미확인".into(),
                Some("login") => format!("{name} 계정 로그인 필요"),
                Some("no_model") => "사용 가능한 기본 모델 없음".into(),
                Some("limited") => "한도 소진".into(),
                Some("changed") => "예약 변경".into(),
                Some("expired") => "시간대 지남".into(),
                Some("unconfirmed") => "결과 미확인".into(),
                _ => "실패".into(),
            }
        };
        rows.push(format!("최근 {text} · {result}"));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn taskbar_defaults_to_inline_and_preserves_a_saved_style() {
        assert_eq!(Display::load(&Value::Null).panel, 0);
        assert_eq!(Display::load(&Value::Null).layout, 2);
        assert_eq!(Display::load(&json!({"layout": "cards"})).layout, 4);
        assert_eq!(Display::load(&json!({"panel": "stacked"})).panel, 1);
        assert_eq!(Display::load(&json!({"panel": "rings"})).panel, 2);
    }

    #[test]
    fn taskbar_and_details_keep_periods_and_exclude_expired_values() {
        let data = json!({
            "status": "ok", "received": 1000,
            "windows": [
                {"minutes": 300, "percent": 88, "resets": 2700},
                {"minutes": 10080, "percent": 0.01, "received": 1100}
            ],
            "models": [{"name": "Fable", "minutes": 10080, "percent": 20, "resets": 4000}]
        });
        assert_eq!(
            PanelService::new(&data, 2900.0),
            PanelService {
                values: [None, Some(0.01)],
                stale: [false, true],
                flags: "F".into(),
            }
        );
        assert!(PanelService::new(&data, 4000.0).flags.is_empty());
        let detail = DetailService::new("Claude", &data, 2900.0);
        assert_eq!(detail.periods, [None, Some(0.01)]);
        assert_eq!(detail.rows[0].note, "초기화 후 새 값 대기");
        assert_eq!(detail.rows[1].amount, "<0.1%*");
        assert_eq!(detail.rows[2].amount, "20%*");
        assert!(detail.rows[2].model);
        assert!(
            !DetailService::new("Claude", &data, 4000.0)
                .rows
                .iter()
                .any(|row| row.model)
        );
    }
}
