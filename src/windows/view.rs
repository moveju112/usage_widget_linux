use crate::schedule::local_datetime;
use serde_json::Value;

const PERIODS: [(u64, &str); 2] = [(300, "5시간"), (10080, "7일")];

pub(super) fn amounts(data: &Value, now: f64) -> String {
    PERIODS
        .into_iter()
        .map(|(period, label)| {
            let row = data["windows"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|row| row["minutes"].as_u64() == Some(period));
            let value = row
                .and_then(|row| reading(row, data, now))
                .unwrap_or_else(|| "—".into());
            format!("{label} {value}")
        })
        .collect::<Vec<_>>()
        .join("  ")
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
