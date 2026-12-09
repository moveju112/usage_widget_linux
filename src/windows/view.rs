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
                .unwrap_or(2),
            layout: ["auto", "list", "meters", "columns"]
                .iter()
                .position(|key| value["layout"] == *key)
                .unwrap_or(0),
        }
    }

    pub fn save(&self) -> io::Result<()> {
        let dir = crate::schedule::config_dir();
        std::fs::create_dir_all(&dir)?;
        let data = serde_json::json!({
            "position": if self.left { "left" } else { "right" },
            "panel": (["inline", "stacked", "rings"][self.panel]),
            "layout": (["auto", "list", "meters", "columns"][self.layout]),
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

pub(super) fn percentages(data: &Value, now: f64) -> [Option<f64>; 2] {
    PERIODS.map(|(minutes, _)| {
        let row = period(data, minutes)?;
        reading(row, data, now)?;
        row["percent"].as_f64()
    })
}

pub(super) fn model_flags(data: &Value, now: f64) -> String {
    let Some(weekly) = percentages(data, now)[1] else {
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
                && reading(row, data, now).is_some()
        })
        .filter_map(|row| row["name"].as_str()?.chars().next())
        .take(4)
        .collect()
}

pub(super) fn amounts(data: &Value, now: f64) -> String {
    PERIODS
        .into_iter()
        .map(|(period, label)| {
            let value = self::period(data, period)
                .and_then(|row| reading(row, data, now))
                .unwrap_or_else(|| "—".into());
            format!("{label} {value}")
        })
        .collect::<Vec<_>>()
        .join("  ")
}

pub(super) fn summary(data: &Value, now: f64) -> String {
    PERIODS
        .into_iter()
        .map(|(minutes, _)| {
            period(data, minutes)
                .and_then(|row| reading(row, data, now))
                .unwrap_or_else(|| "—".into())
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

pub(super) fn meters(data: &Value, now: f64) -> Vec<String> {
    PERIODS
        .into_iter()
        .filter_map(|(minutes, label)| {
            let row = period(data, minutes)?;
            let text = reading(row, data, now)?;
            let filled = (row["percent"].as_f64()?.clamp(0.0, 100.0) / 10.0).round() as usize;
            Some(format!(
                "{label}  {}{}  {text}",
                "━".repeat(filled),
                "─".repeat(10 - filled)
            ))
        })
        .collect()
}

fn reading(row: &Value, data: &Value, now: f64) -> Option<String> {
    if row["resets"].as_f64().is_some_and(|reset| reset <= now) {
        return None;
    }
    let percent = row["percent"].as_f64()?;
    let mut text = if percent > 0.0 && percent < 0.1 {
        "<0.1%".into()
    } else {
        format!("{}%", (percent * 10.0).round() / 10.0)
    };
    if row["received"]
        .as_f64()
        .or_else(|| data["received"].as_f64())
        .is_some_and(|at| now - at >= 1800.0)
    {
        text.push('*');
    }
    Some(text)
}

pub(super) fn details(name: &str, data: &Value, now: f64) -> Vec<String> {
    let mut rows = vec![format!("{name}  {}", amounts(data, now))];
    let status = match data["status"].as_str() {
        None | Some("loading") => "조회 중",
        Some("waiting") => "첫 Claude Code 응답 대기",
        Some("unavailable") => "한도 정보 미제공",
        Some("login") => "로그인 필요",
        Some("missing") => "CLI 미설치",
        Some("timeout") => "조회 시간 초과",
        Some("ok")
            if data["windows"].as_array().is_some_and(|items| {
                !items.is_empty()
                    && items
                        .iter()
                        .all(|item| item["resets"].as_f64().is_some_and(|at| at <= now))
            }) =>
        {
            "초기화 후 새 값 대기"
        }
        Some("ok") => "",
        _ => "조회 실패",
    };
    if !status.is_empty() {
        rows.push(status.into());
    }
    let resets = PERIODS
        .into_iter()
        .filter_map(|(minutes, label)| {
            let row = data["windows"]
                .as_array()?
                .iter()
                .find(|row| row["minutes"].as_u64() == Some(minutes))?;
            let at = row["resets"].as_f64().filter(|at| *at > now)?;
            let at = local_datetime(at as i64)?;
            Some(format!("{label} {}", at.format("%m/%d %H:%M")))
        })
        .collect::<Vec<_>>();
    if !resets.is_empty() {
        rows.push(format!("초기화  {}", resets.join("  ")));
    }
    for model in data["models"].as_array().into_iter().flatten() {
        if let (Some(name), Some(percent)) = (model["name"].as_str(), reading(model, data, now)) {
            rows.push(format!("{name}  {percent}"));
        }
    }
    if rows
        .iter()
        .any(|row| row.ends_with('*') || row.contains("*  "))
    {
        rows.push("* 오래된 기록".into());
    }
    rows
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
    fn taskbar_and_details_keep_periods_and_exclude_expired_values() {
        let data = json!({
            "status": "ok", "received": 1000,
            "windows": [
                {"minutes": 300, "percent": 88, "resets": 2700},
                {"minutes": 10080, "percent": 0.01, "received": 1100}
            ],
            "models": [{"name": "Fable", "percent": 20, "resets": 4000}]
        });
        assert_eq!(amounts(&data, 2800.0), "5시간 —  7일 <0.1%");
        assert_eq!(
            details("Claude", &data, 2900.0),
            [
                "Claude  5시간 —  7일 <0.1%*",
                "Fable  20%*",
                "* 오래된 기록"
            ]
        );
        assert!(
            !details("Claude", &data, 4000.0)
                .iter()
                .any(|line| line.contains("Fable"))
        );
    }
}
