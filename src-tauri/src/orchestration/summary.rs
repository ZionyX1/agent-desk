//! Per-agent usage totals from the Activity Log and a short daily summary in Thai.
//!
//! The summary is assembled from data AgentDesk already has (activity log, the dispatch plan,
//! open PRs), so it costs no CLI turns and does not count against the scheduled-task cap.

use serde::{Deserialize, Serialize};

use super::github::{CiState, PullRequestInfo};
use super::tasks::WavePlan;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsageRow {
    pub agent_id: String,
    pub agent_name: String,
    pub backend: Option<String>,
    pub status: Option<String>,
    pub paused: bool,
    pub turns: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    pub cost_usd: f64,
    pub busy_ms: u64,
    pub errors: u64,
    pub rate_limits: u64,
    pub last_activity: Option<String>,
}

fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn fmt_minutes(ms: u64) -> String {
    let min = ms / 60_000;
    if min >= 60 {
        format!("{} ชม. {} นาที", min / 60, min % 60)
    } else {
        format!("{min} นาที")
    }
}

/// Builds the Thai daily summary. `plan` and `prs` are optional (no repo / no `gh`).
pub fn format_daily_summary_th(
    date: &str,
    usage: &[AgentUsageRow],
    plan: Option<&WavePlan>,
    prs: Option<&[PullRequestInfo]>,
    notes: &[String],
) -> String {
    let mut out = format!("สรุปวันที่ {date}\n");

    let active: Vec<&AgentUsageRow> = usage.iter().filter(|u| u.turns > 0).collect();
    let turns: u64 = active.iter().map(|u| u.turns).sum();
    let tin: u64 = active.iter().map(|u| u.input_tokens).sum();
    let tout: u64 = active.iter().map(|u| u.output_tokens).sum();
    let tcache: u64 = active.iter().map(|u| u.cache_read_tokens).sum();
    let errors: u64 = active.iter().map(|u| u.errors).sum();
    let limits: u64 = active.iter().map(|u| u.rate_limits).sum();
    let cache_summary = if tcache > 0 {
        format!(" (+cache {})", fmt_tokens(tcache))
    } else {
        String::new()
    };
    out.push_str(&format!(
        "\nAgent: ทำงาน {} ตัว, {turns} turn, token เข้า {}{} / ออก {}, error {errors}, ชน rate limit {limits}\n",
        active.len(),
        fmt_tokens(tin),
        cache_summary,
        fmt_tokens(tout)
    ));
    for u in &active {
        let agent_cache = if u.cache_read_tokens > 0 {
            format!(" (+cache {})", fmt_tokens(u.cache_read_tokens))
        } else {
            String::new()
        };
        let mut line = format!(
            "- {}: {} turn, {}, token {}{} / {}",
            u.agent_name,
            u.turns,
            fmt_minutes(u.busy_ms),
            fmt_tokens(u.input_tokens),
            agent_cache,
            fmt_tokens(u.output_tokens)
        );
        if u.errors > 0 {
            line.push_str(&format!(", error {}", u.errors));
        }
        if u.rate_limits > 0 {
            line.push_str(&format!(", rate limit {}", u.rate_limits));
        }
        if u.paused {
            line.push_str(" (หยุดชั่วคราวอยู่)");
        }
        out.push_str(&line);
        out.push('\n');
    }

    if let Some(p) = plan {
        out.push_str(&format!(
            "\nTask: กำลังทำ/รอรีวิว {} ตัว ({}), เริ่มได้ถัดไป {} ตัว, รอไว้ {} ตัว\n",
            p.running.len(),
            if p.running.is_empty() {
                "-".to_string()
            } else {
                p.running.join(", ")
            },
            p.entries.len(),
            p.held_back.len()
        ));
        if !p.entries.is_empty() {
            out.push_str(&format!(
                "- wave ถัดไป: {}\n",
                p.entries
                    .iter()
                    .map(|e| e.task_id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }

    if let Some(prs) = prs {
        let ready = prs.iter().filter(|p| p.ready_to_merge).count();
        let failing = prs.iter().filter(|p| p.ci == CiState::Failure).count();
        let human = prs.iter().filter(|p| p.needs_human_review).count();
        out.push_str(&format!(
            "\nPR: เปิดอยู่ {} ตัว, พร้อม merge {ready}, CI พัง {failing}, ต้องให้คุณ/Claude รีวิว {human}\n",
            prs.len()
        ));
        for p in prs.iter().filter(|p| !p.ready_to_merge).take(5) {
            out.push_str(&format!(
                "- #{} {}: {}\n",
                p.number,
                p.title,
                p.blockers.join("; ")
            ));
        }
    }

    if !notes.is_empty() {
        out.push_str("\nหมายเหตุ:\n");
        for n in notes {
            out.push_str(&format!("- {n}\n"));
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thai_summary_lists_agents_and_totals() {
        let usage = vec![
            AgentUsageRow {
                agent_name: "agy Implementer · T-002".into(),
                turns: 4,
                input_tokens: 120_000,
                output_tokens: 8_500,
                busy_ms: 95 * 60_000,
                errors: 1,
                ..Default::default()
            },
            AgentUsageRow {
                agent_name: "idle".into(),
                ..Default::default()
            },
        ];
        let text = format_daily_summary_th("2026-12-14", &usage, None, None, &["gh ไม่พร้อม".into()]);
        assert!(text.starts_with("สรุปวันที่ 2026-12-14"));
        assert!(text.contains("ทำงาน 1 ตัว, 4 turn"));
        assert!(text.contains(
            "agy Implementer · T-002: 4 turn, 1 ชม. 35 นาที, token 120.0k / 8.5k, error 1"
        ));
        assert!(!text.contains("idle"));
        assert!(text.contains("gh ไม่พร้อม"));

        let cached_usage = vec![AgentUsageRow {
            agent_name: "agy Worker".into(),
            turns: 2,
            input_tokens: 50_000,
            output_tokens: 4_000,
            cache_read_tokens: 1_500_000,
            busy_ms: 10 * 60_000,
            ..Default::default()
        }];
        let cached_text = format_daily_summary_th("2026-12-15", &cached_usage, None, None, &[]);
        assert!(cached_text.contains("token เข้า 50.0k (+cache 1.5M) / ออก 4.0k"));
        assert!(cached_text.contains("token 50.0k (+cache 1.5M) / 4.0k"));
    }
}
