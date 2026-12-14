//! Read-only parser for the mech-agent-kit task files (`docs/tasks/T-*.md`) and the shared
//! whiteboard (`docs/STATUS.md`), plus a deterministic dispatch-wave planner that enforces
//! `docs/PARALLEL.md` §3 and §7:
//!
//! 1. `Touches` of tasks running together must not overlap (directory prefix counts as overlap),
//! 2. every `Depends on` task must be `done` (merged),
//! 3. at most `STUDIO_SLOTS` running tasks may need Studio,
//! 4. implementers running ≤ "Implementers allowed now", PRs waiting for review < 4.
//!
//! AgentDesk never writes `docs/STATUS.md`: it stays the single source of truth owned by the
//! Dispatcher/Integrator. The planner only reads it (plus the list of existing task worktrees,
//! so a task whose worktree already exists counts as running even before STATUS.md says so).

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// PARALLEL.md §7: the Dispatcher stops launching when this many PRs wait for review.
pub const MAX_PRS_AWAITING_REVIEW: u32 = 4;
/// AGENTS.md §4: default `STUDIO_SLOTS` when STATUS.md does not say.
pub const DEFAULT_STUDIO_SLOTS: u32 = 2;
/// PARALLEL.md §1: start with 3 implementers.
pub const DEFAULT_IMPLEMENTERS_ALLOWED: u32 = 3;
/// PARALLEL.md §4: slot n uses Rojo port 3487n.
pub const ROJO_PORT_BASE: u16 = 34870;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaskState {
    Draft,
    Ready,
    InProgress,
    Review,
    Done,
    Blocked,
    Todo,
    Unknown,
}

impl TaskState {
    pub fn parse(raw: &str) -> Self {
        let first = raw
            .trim()
            .trim_start_matches(['*', '_', '`'])
            .split(|c: char| c.is_whitespace() || c == '(' || c == '—' || c == ',' || c == '|')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match first.as_str() {
            "draft" => Self::Draft,
            "ready" => Self::Ready,
            "in-progress" | "in_progress" | "inprogress" | "running" => Self::InProgress,
            "review" | "in-review" => Self::Review,
            "done" | "merged" => Self::Done,
            "blocked" => Self::Blocked,
            "todo" => Self::Todo,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskOwner {
    Implementer,
    Claude,
    Human,
}

/// One parsed `docs/tasks/T-XXX-*.md` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSpec {
    pub id: String,
    pub title: String,
    pub file: String,
    pub header_status: String,
    pub lane: String,
    pub touches: Vec<String>,
    pub needs_studio: bool,
    pub review_tier: String,
    pub depends_on: Vec<String>,
    pub branch: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueRow {
    pub task: String,
    pub title: String,
    pub lane: String,
    pub studio: String,
    pub tier: String,
    pub depends: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotRow {
    pub slot: String,
    pub rojo_port: Option<u16>,
    pub held_by: String,
    pub task: String,
}

impl SlotRow {
    pub fn is_free(&self) -> bool {
        let h = self.held_by.trim().to_ascii_lowercase();
        h.is_empty() || h == "free" || h == "-" || h == "–"
    }
}

/// Parsed `docs/STATUS.md`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusBoard {
    pub implementers_allowed: Option<u32>,
    pub studio_slots: Option<u32>,
    pub queue: Vec<QueueRow>,
    pub slots: Vec<SlotRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaveEntry {
    pub task_id: String,
    pub title: String,
    pub lane: String,
    pub owner: TaskOwner,
    pub review_tier: String,
    pub needs_studio: bool,
    pub studio_slot: Option<String>,
    pub rojo_port: Option<u16>,
    pub branch: String,
    pub touches: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeldBack {
    pub task_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WavePlan {
    pub date: String,
    pub implementers_allowed: u32,
    pub studio_slots: u32,
    pub implementers_running: u32,
    pub prs_awaiting_review: u32,
    pub running: Vec<String>,
    pub entries: Vec<WaveEntry>,
    pub held_back: Vec<HeldBack>,
    pub warnings: Vec<String>,
    /// Plain-text wave in the PARALLEL.md §3 format, ready to show to the human before "go".
    pub summary_text: String,
}

fn header_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\*\*([^*]+?):\*\*\s*(.*)$").expect("valid regex"))
}

fn task_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b([TB]-\d{3,4})\b").expect("valid regex"))
}

fn backtick_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"`([^`]+)`").expect("valid regex"))
}

fn branch_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\b((?:task|spike|fix|bug|b)/[A-Za-z0-9._-]+(?:/[A-Za-z0-9._-]+)*)")
            .expect("valid regex")
    })
}

/// Normalizes a `Touches` path for prefix comparison: forward slashes, no `./`, no trailing
/// `/` or `*`, lower-case (Windows file systems are case-insensitive).
pub fn normalize_touch_path(raw: &str) -> Option<String> {
    let mut p = raw.trim().replace('\\', "/");
    while let Some(rest) = p.strip_prefix("./") {
        p = rest.to_string();
    }
    let trimmed = p.trim();
    // `/` or `.` means the whole repo (e.g. T-001 project scaffolding): overlaps everything.
    if trimmed == "/" || trimmed == "." {
        return Some(String::new());
    }
    let p = trimmed
        .trim_end_matches(|c| c == '*' || c == '/')
        .trim()
        .to_ascii_lowercase();
    if p.is_empty() || p.contains("..") || p.contains(' ') {
        return None;
    }
    Some(p)
}

/// `true` when two normalized `Touches` paths overlap (equal, or one is a directory prefix of
/// the other). PARALLEL.md §3: "directory prefix match counts as overlap".
pub fn touches_overlap(a: &str, b: &str) -> bool {
    a.is_empty()
        || b.is_empty()
        || a == b
        || a.starts_with(&format!("{b}/"))
        || b.starts_with(&format!("{a}/"))
}

fn parse_touches(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = backtick_re()
        .captures_iter(raw)
        .filter_map(|c| normalize_touch_path(&c[1]))
        .collect();
    if out.is_empty() {
        // Fallback: comma separated, first whitespace token of each part.
        out = raw
            .split(',')
            .filter_map(|part| part.split_whitespace().next())
            .filter(|t| t.contains('/') || t.contains('.'))
            .filter_map(normalize_touch_path)
            .collect();
    }
    out.sort();
    out.dedup();
    out
}

/// Parses one task file. `file_name` is used for the id fallback and in warnings.
pub fn parse_task_file(file_name: &str, text: &str) -> TaskSpec {
    let mut warnings = Vec::new();
    let mut fields: HashMap<String, String> = HashMap::new();
    let mut title = String::new();
    let mut id_from_title: Option<String> = None;

    for line in text.lines() {
        let trimmed = line.trim();
        if title.is_empty() {
            if let Some(h) = trimmed.strip_prefix("# ") {
                id_from_title = task_id_re().captures(h).map(|c| c[1].to_string());
                title = h
                    .split_once('—')
                    .or_else(|| h.split_once(" - "))
                    .map(|(_, t)| t.trim().to_string())
                    .unwrap_or_else(|| h.trim().to_string());
                continue;
            }
        }
        if trimmed.starts_with("## ") {
            // Header block ends at the first section.
            if !fields.is_empty() {
                break;
            }
            continue;
        }
        if let Some(c) = header_re().captures(trimmed) {
            let key = c[1].trim().to_ascii_lowercase();
            fields.entry(key).or_insert_with(|| c[2].trim().to_string());
        }
    }

    let id = id_from_title
        .or_else(|| task_id_re().captures(file_name).map(|c| c[1].to_string()))
        .unwrap_or_else(|| file_name.trim_end_matches(".md").to_string());

    let get = |k: &str| fields.get(k).cloned().unwrap_or_default();

    let touches_raw = get("touches");
    let touches = parse_touches(&touches_raw);
    if touches.is_empty() {
        warnings.push(format!("{id}: `Touches` is missing or has no paths"));
    }

    let needs_studio_raw = get("needs studio").to_ascii_lowercase();
    let needs_studio = needs_studio_raw.starts_with("yes") || needs_studio_raw.starts_with("true");
    if needs_studio_raw.is_empty() {
        warnings.push(format!("{id}: `Needs Studio` is missing (treated as no)"));
    }

    let lane = get("lane")
        .split(|c: char| c.is_whitespace() || c == '(' || c == '|')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();

    // Ignore ids mentioned in trailing prose: "T-009 (Types contract) — not T-003 data".
    let depends_full = get("depends on");
    let depends_raw = depends_full
        .split(['—', '('])
        .next()
        .filter(|head| task_id_re().is_match(head))
        .unwrap_or(&depends_full)
        .to_string();
    let mut depends_on: Vec<String> = task_id_re()
        .captures_iter(&depends_raw)
        .map(|c| c[1].to_string())
        .filter(|d| d != &id)
        .collect();
    depends_on.dedup();

    let branch_raw = fields
        .get("branch / worktree")
        .or_else(|| fields.get("branch"))
        .cloned()
        .unwrap_or_default();
    let branch = branch_re().captures(&branch_raw).map(|c| c[1].to_string());

    TaskSpec {
        id,
        title,
        file: file_name.to_string(),
        header_status: get("status"),
        lane,
        touches,
        needs_studio,
        review_tier: get("review tier"),
        depends_on,
        branch,
        warnings,
    }
}

fn split_table_row(line: &str) -> Option<Vec<String>> {
    let t = line.trim();
    if !t.starts_with('|') {
        return None;
    }
    let inner = t.trim_start_matches('|').trim_end_matches('|');
    Some(inner.split('|').map(|c| c.trim().to_string()).collect())
}

fn is_separator_row(cells: &[String]) -> bool {
    cells
        .iter()
        .all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':' || ch == ' '))
}

/// Parses `docs/STATUS.md`.
pub fn parse_status_md(text: &str) -> StatusBoard {
    static IMPL_RE: OnceLock<Regex> = OnceLock::new();
    static SLOTS_RE: OnceLock<Regex> = OnceLock::new();
    let impl_re = IMPL_RE.get_or_init(|| {
        Regex::new(r"(?i)implementers allowed now:?\**\s*:?\s*(\d+)").expect("valid regex")
    });
    let slots_re = SLOTS_RE
        .get_or_init(|| Regex::new(r"STUDIO_SLOTS:?\**\s*:?\s*(\d+)").expect("valid regex"));

    let mut board = StatusBoard {
        implementers_allowed: impl_re.captures(text).and_then(|c| c[1].parse().ok()),
        studio_slots: slots_re.captures(text).and_then(|c| c[1].parse().ok()),
        ..Default::default()
    };

    #[derive(PartialEq)]
    enum Section {
        None,
        Queue,
        Slots,
    }
    let mut section = Section::None;
    let mut header: Vec<String> = Vec::new();

    for line in text.lines() {
        let t = line.trim();
        if let Some(h) = t.strip_prefix("## ") {
            let h = h.to_ascii_lowercase();
            section = if h.starts_with("queue") {
                Section::Queue
            } else if h.starts_with("studio slots") {
                Section::Slots
            } else {
                Section::None
            };
            header.clear();
            continue;
        }
        if section == Section::None {
            continue;
        }
        let Some(cells) = split_table_row(t) else {
            continue;
        };
        if is_separator_row(&cells) {
            continue;
        }
        if header.is_empty() {
            header = cells.iter().map(|c| c.to_ascii_lowercase()).collect();
            continue;
        }
        let col = |name: &str| -> String {
            header
                .iter()
                .position(|h| h.starts_with(name))
                .and_then(|i| cells.get(i))
                .cloned()
                .unwrap_or_default()
        };
        match section {
            Section::Queue => board.queue.push(QueueRow {
                task: col("task"),
                title: col("title"),
                lane: col("lane"),
                studio: col("studio"),
                tier: col("tier"),
                depends: col("depends"),
                status: col("status"),
            }),
            Section::Slots => board.slots.push(SlotRow {
                slot: col("slot"),
                rojo_port: col("rojo").trim().parse().ok(),
                held_by: col("held"),
                task: col("task"),
            }),
            Section::None => {}
        }
    }
    board
}

/// Branch name for a task: the one named in the task file, or `task/<id>-<slug>`.
pub fn branch_name_for(task: &TaskSpec) -> String {
    if let Some(b) = &task.branch {
        return b.clone();
    }
    let slug: String = task
        .title
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .take(5)
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        format!("task/{}", task.id)
    } else {
        format!("task/{}-{}", task.id, slug)
    }
}

fn owner_for(task: Option<&TaskSpec>, row: Option<&QueueRow>) -> TaskOwner {
    let status = row
        .map(|r| r.status.to_ascii_lowercase())
        .unwrap_or_default();
    let header = task
        .map(|t| t.header_status.to_ascii_lowercase())
        .unwrap_or_default();
    let lane = task
        .map(|t| t.lane.clone())
        .or_else(|| row.map(|r| r.lane.clone()))
        .unwrap_or_default();
    if row
        .map(|r| r.task.to_ascii_lowercase().contains("human"))
        .unwrap_or(false)
    {
        return TaskOwner::Human;
    }
    if lane.eq_ignore_ascii_case("K")
        || status.contains("claude")
        || header.contains("claude implements")
    {
        return TaskOwner::Claude;
    }
    TaskOwner::Implementer
}

/// Computes the next dispatch wave. `worktree_task_ids` are tasks that already have a
/// worktree (treated as in-progress even if STATUS.md was not updated yet).
pub fn plan_wave(
    tasks: &[TaskSpec],
    board: &StatusBoard,
    worktree_task_ids: &HashSet<String>,
    studio_leases: &HashMap<String, String>,
    date: &str,
) -> WavePlan {
    let mut warnings: Vec<String> = Vec::new();
    for t in tasks {
        warnings.extend(t.warnings.iter().cloned());
    }

    let by_id: HashMap<&str, &TaskSpec> = tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let rows_by_id: HashMap<String, &QueueRow> = board
        .queue
        .iter()
        .filter_map(|r| {
            task_id_re()
                .captures(&r.task)
                .map(|c| (c[1].to_string(), r))
        })
        .collect();

    // Queue order from STATUS.md, then any task file not listed there.
    let mut order: Vec<String> = Vec::new();
    for r in &board.queue {
        if let Some(c) = task_id_re().captures(&r.task) {
            let id = c[1].to_string();
            if !order.contains(&id) {
                order.push(id);
            }
        }
    }
    let mut unlisted: Vec<&TaskSpec> = tasks.iter().filter(|t| !order.contains(&t.id)).collect();
    unlisted.sort_by(|a, b| a.id.cmp(&b.id));
    for t in unlisted {
        warnings.push(format!(
            "{}: task file exists but is not in the STATUS.md queue (using its header status)",
            t.id
        ));
        order.push(t.id.clone());
    }

    // Effective state: STATUS.md row wins (single source of truth); header is a fallback.
    let state_of = |id: &str| -> TaskState {
        if let Some(r) = rows_by_id.get(id) {
            let s = TaskState::parse(&r.status);
            if s != TaskState::Unknown {
                return s;
            }
        }
        by_id
            .get(id)
            .map(|t| TaskState::parse(&t.header_status))
            .unwrap_or(TaskState::Unknown)
    };

    for id in &order {
        if let (Some(t), Some(r)) = (by_id.get(id.as_str()), rows_by_id.get(id)) {
            let hs = TaskState::parse(&t.header_status);
            let rs = TaskState::parse(&r.status);
            if hs != TaskState::Unknown && rs != TaskState::Unknown && hs != rs {
                warnings.push(format!(
                    "{id}: task file says `{}` but STATUS.md says `{}` — STATUS.md wins",
                    t.header_status, r.status
                ));
            }
        }
    }

    let implementers_allowed = board
        .implementers_allowed
        .unwrap_or(DEFAULT_IMPLEMENTERS_ALLOWED);
    let studio_slots = board.studio_slots.unwrap_or(DEFAULT_STUDIO_SLOTS);

    // Running work occupies Touches; in-progress implementers occupy WIP; Studio tasks occupy slots.
    let mut running: Vec<String> = Vec::new();
    let mut occupied: Vec<(String, String)> = Vec::new(); // (path, task id)
    let mut implementers_running = 0u32;
    let mut prs_awaiting_review = 0u32;
    let mut studio_running = 0u32;

    for id in &order {
        let mut st = state_of(id);
        if worktree_task_ids.contains(id) && matches!(st, TaskState::Ready | TaskState::Draft) {
            warnings.push(format!(
                "{id}: a worktree exists but STATUS.md says `ready` — counted as in-progress; update STATUS.md"
            ));
            st = TaskState::InProgress;
        }
        if !matches!(st, TaskState::InProgress | TaskState::Review) {
            continue;
        }
        running.push(id.clone());
        if let Some(t) = by_id.get(id.as_str()) {
            for p in &t.touches {
                occupied.push((p.clone(), id.clone()));
            }
            let owner = owner_for(Some(t), rows_by_id.get(id).copied());
            if st == TaskState::InProgress {
                if owner == TaskOwner::Implementer {
                    implementers_running += 1;
                }
                if t.needs_studio {
                    studio_running += 1;
                }
            }
        }
        if st == TaskState::Review {
            prs_awaiting_review += 1;
        }
    }

    // Free numbered Studio slots (the Integrator slot `I` is never handed to implementers).
    let mut free_slots: Vec<(String, u16)> = Vec::new();
    let numbered: Vec<&SlotRow> = board
        .slots
        .iter()
        .filter(|s| s.slot.trim().parse::<u16>().is_ok())
        .collect();
    // A slot is held if STATUS.md says so OR a task worktree holds a lease on it
    // (`studio_leases`: slot -> task id; leases die with their worktree).
    let mut held: HashSet<String> = numbered
        .iter()
        .filter(|s| !s.is_free())
        .map(|s| s.slot.trim().to_string())
        .collect();
    for (slot, task) in studio_leases {
        let shown_free = numbered
            .iter()
            .any(|s| s.slot.trim() == slot.as_str() && s.is_free());
        if shown_free {
            warnings.push(format!(
                "Studio slot {slot} is held by {task}'s worktree but STATUS.md shows it free — update STATUS.md"
            ));
        }
        held.insert(slot.clone());
    }
    if numbered.is_empty() {
        for n in 1..=studio_slots {
            if !held.contains(&n.to_string()) {
                free_slots.push((n.to_string(), ROJO_PORT_BASE + n as u16));
            }
        }
    } else {
        for s in &numbered {
            let slot = s.slot.trim().to_string();
            if !held.contains(&slot) {
                let n: u16 = slot.parse().unwrap_or(0);
                free_slots.push((slot, s.rojo_port.unwrap_or(ROJO_PORT_BASE + n)));
            }
        }
    }
    let studio_in_use = (held.len() as u32).max(studio_running);
    let mut studio_budget = studio_slots.saturating_sub(studio_in_use);
    free_slots.truncate(studio_budget as usize);

    let mut entries: Vec<WaveEntry> = Vec::new();
    let mut held_back: Vec<HeldBack> = Vec::new();
    let mut selected_implementers = 0u32;

    for id in &order {
        if running.contains(id) {
            continue;
        }
        let row = rows_by_id.get(id).copied();
        if row
            .map(|r| r.task.to_ascii_lowercase().contains("human"))
            .unwrap_or(false)
        {
            continue;
        }
        if state_of(id) != TaskState::Ready {
            continue;
        }
        let Some(task) = by_id.get(id.as_str()).copied() else {
            held_back.push(HeldBack {
                task_id: id.clone(),
                reason: "listed in STATUS.md but no task file in docs/tasks/".into(),
            });
            continue;
        };
        let owner = owner_for(Some(task), row);
        if owner == TaskOwner::Human {
            continue;
        }

        if task.touches.is_empty() {
            held_back.push(HeldBack {
                task_id: id.clone(),
                reason: "`Touches` is empty — cannot check for conflicts".into(),
            });
            continue;
        }

        let unmet: Vec<String> = task
            .depends_on
            .iter()
            .filter(|d| state_of(d) != TaskState::Done)
            .map(|d| {
                let st = state_of(d);
                if st == TaskState::Unknown
                    && !by_id.contains_key(d.as_str())
                    && !rows_by_id.contains_key(d)
                {
                    format!("{d} (unknown)")
                } else {
                    format!(
                        "{d} ({})",
                        serde_json::to_value(st)
                            .ok()
                            .and_then(|v| v.as_str().map(String::from))
                            .unwrap_or_default()
                    )
                }
            })
            .collect();
        if !unmet.is_empty() {
            held_back.push(HeldBack {
                task_id: id.clone(),
                reason: format!("waits for {} to be merged", unmet.join(", ")),
            });
            continue;
        }

        let conflict = task.touches.iter().find_map(|p| {
            occupied
                .iter()
                .find(|(q, _)| touches_overlap(p, q))
                .map(|(q, other)| {
                    let show = |x: &str| {
                        if x.is_empty() {
                            "/".to_string()
                        } else {
                            x.to_string()
                        }
                    };
                    format!("touches `{}` — overlaps {other} (`{}`)", show(p), show(q))
                })
        });
        if let Some(reason) = conflict {
            held_back.push(HeldBack {
                task_id: id.clone(),
                reason,
            });
            continue;
        }

        if owner == TaskOwner::Implementer {
            if prs_awaiting_review >= MAX_PRS_AWAITING_REVIEW {
                held_back.push(HeldBack {
                    task_id: id.clone(),
                    reason: format!(
                        "{prs_awaiting_review} PRs already wait for review (limit {MAX_PRS_AWAITING_REVIEW})"
                    ),
                });
                continue;
            }
            if implementers_running + selected_implementers >= implementers_allowed {
                held_back.push(HeldBack {
                    task_id: id.clone(),
                    reason: format!("WIP limit reached ({implementers_allowed} implementers)"),
                });
                continue;
            }
        }

        let mut studio_slot = None;
        let mut rojo_port = None;
        if task.needs_studio {
            if studio_budget == 0 || free_slots.is_empty() {
                held_back.push(HeldBack {
                    task_id: id.clone(),
                    reason: format!("needs Studio but all {studio_slots} STUDIO_SLOTS are in use"),
                });
                continue;
            }
            let (slot, port) = free_slots.remove(0);
            studio_budget -= 1;
            studio_slot = Some(slot);
            rojo_port = Some(port);
        }

        if owner == TaskOwner::Implementer {
            selected_implementers += 1;
        }
        for p in &task.touches {
            occupied.push((p.clone(), id.clone()));
        }
        entries.push(WaveEntry {
            task_id: id.clone(),
            title: task.title.clone(),
            lane: task.lane.clone(),
            owner,
            review_tier: task.review_tier.clone(),
            needs_studio: task.needs_studio,
            studio_slot,
            rojo_port,
            branch: branch_name_for(task),
            touches: task.touches.clone(),
        });
    }

    let summary_text = format_wave_text(date, &entries, &held_back);

    WavePlan {
        date: date.to_string(),
        implementers_allowed,
        studio_slots,
        implementers_running,
        prs_awaiting_review,
        running,
        entries,
        held_back,
        warnings,
        summary_text,
    }
}

fn format_wave_text(date: &str, entries: &[WaveEntry], held: &[HeldBack]) -> String {
    let wave = if entries.is_empty() {
        "(nothing can start)".to_string()
    } else {
        entries
            .iter()
            .map(|e| {
                let studio = match &e.studio_slot {
                    Some(s) => format!("Studio slot {s}, port {}", e.rojo_port.unwrap_or(0)),
                    None => "no Studio".to_string(),
                };
                let who = if e.owner == TaskOwner::Claude {
                    ", Claude"
                } else {
                    ""
                };
                format!("{} (lane {}, {}{})", e.task_id, e.lane, studio, who)
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut out = format!("Wave {date}: {wave}");
    if !held.is_empty() {
        out.push_str("\nHeld back: ");
        out.push_str(
            &held
                .iter()
                .map(|h| format!("{} ({})", h.task_id, h.reason))
                .collect::<Vec<_>>()
                .join("; "),
        );
    }
    out
}

/// Reads `docs/STATUS.md` and every `docs/tasks/T-*.md` / `B-*.md` under `repo`.
pub fn load_repo_tasks(repo: &Path) -> Result<(Vec<TaskSpec>, StatusBoard), String> {
    let status_path = repo.join("docs").join("STATUS.md");
    let status_text = std::fs::read_to_string(&status_path)
        .map_err(|e| format!("Cannot read {}: {e}", status_path.display()))?;
    let board = parse_status_md(&status_text);

    let tasks_dir: PathBuf = repo.join("docs").join("tasks");
    let mut tasks = Vec::new();
    let entries = std::fs::read_dir(&tasks_dir)
        .map_err(|e| format!("Cannot read {}: {e}", tasks_dir.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let is_task = (name.starts_with("T-") || name.starts_with("B-")) && name.ends_with(".md");
        if !is_task {
            continue;
        }
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.len() > 512 * 1024 {
            continue;
        }
        let text = std::fs::read_to_string(entry.path()).map_err(|e| e.to_string())?;
        tasks.push(parse_task_file(&name, &text));
    }
    tasks.sort_by(|a, b| a.id.cmp(&b.id));
    Ok((tasks, board))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = r#"# STATUS
**Current week:** 1 of 12
**Implementers allowed now:** 3 (WIP limit until GATE A) · **STUDIO_SLOTS:** 2

## Studio slots
| Slot | Rojo port | Held by | Task | Since |
|---|---|---|---|---|
| 1 | 34871 | free | | |
| 2 | 34872 | free | | |
| I (Integrator) | 34870 | free | main | |

## Queue
| Task | Title | Lane | Studio | Tier | Depends | Status |
|---|---|---|---|---|---|---|
| T-001 | Project setup | T | – | default | – | done |
| T-002 | Movement spike → ADR-001 | W | yes | architecture | T-001 | ready |
| T-007 | CI on PRs | T | – | default | T-001 | ready |
| T-008 | Blender helper add-on | T | – | default | T-001 | ready |
| T-009 | Contracts v0 (Types + Net decl.) | K | – | claude-required | T-001 | ready (Claude) |
| T-003 | Part data + validation | R | – | default | T-009 | ready |
| T-010 | Net runtime + rate limiter | S | yes | claude-required | T-009 | ready |
| (human) | Art style test | – | – | – | – | todo |

## PRs waiting
(none)
"#;

    fn task(
        id: &str,
        lane: &str,
        touches: &str,
        studio: &str,
        deps: &str,
        branch: &str,
    ) -> TaskSpec {
        let text = format!(
            "# {id} — Title of {id}\n\n**Status:** ready (after T-001)\n**Lane:** {lane}\n**Touches:** {touches}\n**Needs Studio:** {studio}\n**Review tier:** default\n**Branch:** {branch}\n**Depends on:** {deps}\n\n## Goal\nx\n**Touches:** `ignored/after/section`\n"
        );
        parse_task_file(&format!("{id}-x.md"), &text)
    }

    fn kit_tasks() -> Vec<TaskSpec> {
        vec![
            task(
                "T-001",
                "T",
                "`rokit.toml`, `default.project.json`, `scripts/`",
                "no",
                "–",
                "task/T-001-setup",
            ),
            task(
                "T-002",
                "W",
                "`spikes/movement/` only (throwaway, separate place file)",
                "yes (slot 1)",
                "T-001",
                "spike/T-002-movement",
            ),
            task(
                "T-007",
                "T",
                "`.github/`, `scripts/check`",
                "no",
                "T-001",
                "task/T-007-ci",
            ),
            task(
                "T-008",
                "T",
                "`tools/blender/`",
                "no",
                "T-001",
                "task/T-008-blender",
            ),
            task(
                "T-009",
                "K",
                "`src/shared/Types/`, `src/shared/Net/init.luau` (declarations only)",
                "no",
                "T-001",
                "task/T-009-contracts-v0 · ../mech-wt/T-009",
            ),
            task(
                "T-003",
                "R",
                "`src/shared/Data/`, `tests/`",
                "no",
                "T-009",
                "",
            ),
            task(
                "T-010",
                "S",
                "`src/shared/Net/`, `src/server/Net/`",
                "yes",
                "T-009",
                "",
            ),
        ]
    }

    #[test]
    fn parses_task_header_fields_from_kit_format() {
        let t = &kit_tasks()[1];
        assert_eq!(t.id, "T-002");
        assert_eq!(t.lane, "W");
        assert_eq!(t.touches, vec!["spikes/movement"]);
        assert!(t.needs_studio);
        assert_eq!(t.depends_on, vec!["T-001"]);
        assert_eq!(t.branch.as_deref(), Some("spike/T-002-movement"));
        let t9 = &kit_tasks()[4];
        assert_eq!(
            t9.touches,
            vec!["src/shared/net/init.luau", "src/shared/types"]
        );
        assert_eq!(t9.branch.as_deref(), Some("task/T-009-contracts-v0"));
        assert_eq!(TaskState::parse(&t9.header_status), TaskState::Ready);
    }

    #[test]
    fn parses_status_board() {
        let b = parse_status_md(STATUS);
        assert_eq!(b.implementers_allowed, Some(3));
        assert_eq!(b.studio_slots, Some(2));
        assert_eq!(b.slots.len(), 3);
        assert_eq!(b.slots[0].rojo_port, Some(34871));
        assert!(b.slots[0].is_free());
        assert_eq!(b.queue.len(), 8);
        assert_eq!(b.queue[4].status, "ready (Claude)");
    }

    #[test]
    fn overlap_is_prefix_based() {
        assert!(touches_overlap(
            "src/shared/net",
            "src/shared/net/init.luau"
        ));
        assert!(touches_overlap(
            "src/shared/net/init.luau",
            "src/shared/net"
        ));
        assert!(touches_overlap("tests", "tests"));
        assert!(!touches_overlap("src/shared/net", "src/shared/network"));
        assert!(!touches_overlap("src/client", "src/server"));
    }

    #[test]
    fn wave_one_after_t001_matches_kit_plan() {
        let plan = plan_wave(&kit_tasks(), &parse_status_md(STATUS), &HashSet::new(), &HashMap::new(), "2026-12-14");
        let ids: Vec<&str> = plan.entries.iter().map(|e| e.task_id.as_str()).collect();
        assert_eq!(ids, vec!["T-002", "T-007", "T-008", "T-009"]);
        let t2 = &plan.entries[0];
        assert_eq!(t2.studio_slot.as_deref(), Some("1"));
        assert_eq!(t2.rojo_port, Some(34871));
        assert_eq!(plan.entries[3].owner, TaskOwner::Claude);
        let held: Vec<&str> = plan.held_back.iter().map(|h| h.task_id.as_str()).collect();
        assert_eq!(held, vec!["T-003", "T-010"]);
        assert!(plan.held_back[0].reason.contains("T-009"));
        assert!(plan
            .summary_text
            .starts_with("Wave 2026-12-14: T-002 (lane W, Studio slot 1, port 34871)"));
    }

    #[test]
    fn wip_limit_and_overlap_and_studio_cap_are_enforced() {
        let mut status = STATUS.replace("allowed now:** 3", "allowed now:** 1");
        status = status.replace(
            "| T-001 | Project setup | T | – | default | – | done |",
            "| T-001 | Project setup | T | – | default | – | done |",
        );
        let plan = plan_wave(&kit_tasks(), &parse_status_md(&status), &HashSet::new(), &HashMap::new(), "d");
        let ids: Vec<&str> = plan.entries.iter().map(|e| e.task_id.as_str()).collect();
        // One implementer allowed: T-002 goes, T-007/T-008 wait; Claude's T-009 is not counted.
        assert_eq!(ids, vec!["T-002", "T-009"]);
        assert!(plan
            .held_back
            .iter()
            .any(|h| h.task_id == "T-007" && h.reason.contains("WIP")));

        // Overlap: T-010 (src/shared/Net/) vs T-009 (src/shared/Net/init.luau) once T-009 is done
        // is fine, but while T-009 is in progress it must be held.
        let st2 = STATUS.replace("| T-009 | Contracts v0 (Types + Net decl.) | K | – | claude-required | T-001 | ready (Claude) |", "| T-009 | Contracts v0 | K | – | claude-required | T-001 | in-progress |")
            .replace("| T-010 | Net runtime + rate limiter | S | yes | claude-required | T-009 | ready |", "| T-010 | Net runtime | S | yes | claude-required | – | ready |");
        let mut tasks = kit_tasks();
        tasks[6].depends_on.clear();
        let plan2 = plan_wave(&tasks, &parse_status_md(&st2), &HashSet::new(), &HashMap::new(), "d");
        let h = plan2
            .held_back
            .iter()
            .find(|h| h.task_id == "T-010")
            .expect("T-010 held");
        assert!(h.reason.contains("overlaps T-009"), "{}", h.reason);

        // Studio cap: both slots held -> T-002 held.
        let st3 = STATUS
            .replace(
                "| 1 | 34871 | free | | |",
                "| 1 | 34871 | agy-1 | T-0xx | |",
            )
            .replace(
                "| 2 | 34872 | free | | |",
                "| 2 | 34872 | agy-2 | T-0yy | |",
            );
        let plan3 = plan_wave(&kit_tasks(), &parse_status_md(&st3), &HashSet::new(), &HashMap::new(), "d");
        assert!(plan3
            .held_back
            .iter()
            .any(|h| h.task_id == "T-002" && h.reason.contains("STUDIO_SLOTS")));
    }

    #[test]
    fn existing_worktree_counts_as_running_and_t001_alone_before_merge() {
        let st = STATUS.replace(
            "| T-001 | Project setup | T | – | default | – | done |",
            "| T-001 | Project setup | T | – | default | – | ready |",
        );
        let plan = plan_wave(&kit_tasks(), &parse_status_md(&st), &HashSet::new(), &HashMap::new(), "d");
        let ids: Vec<&str> = plan.entries.iter().map(|e| e.task_id.as_str()).collect();
        assert_eq!(ids, vec!["T-001"], "Wave 0 is T-001 alone");

        let mut wt = HashSet::new();
        wt.insert("T-001".to_string());
        let plan2 = plan_wave(&kit_tasks(), &parse_status_md(&st), &wt, &HashMap::new(), "d");
        assert!(plan2.entries.is_empty());
        assert_eq!(plan2.running, vec!["T-001"]);
        assert!(plan2.warnings.iter().any(|w| w.contains("worktree exists")));
    }

    #[test]
    fn repo_root_touch_and_prose_dependencies() {
        let t1 = parse_task_file(
            "T-001-project-setup.md",
            "# T-001 — Project setup\n**Touches:** `/` (repo scaffolding: rokit.toml, src/*/init.*, scripts/)\n**Needs Studio:** no\n**Depends on:** —\n",
        );
        assert_eq!(t1.touches, vec![String::new()]);
        assert!(t1.depends_on.is_empty());
        assert!(touches_overlap("", "src/client"));
        let t4 = parse_task_file(
            "T-004-stat-calculator.md",
            "# T-004 — StatCalculator\n**Touches:** `tests/fixtures/`\n**Needs Studio:** no\n**Depends on:** T-009 (Types contract) — use test fixtures, not T-003 data, so it can run in parallel with T-003\n",
        );
        assert_eq!(t4.depends_on, vec!["T-009"]);
        let t11 = parse_task_file("T-011.md", "# T-011 — Sim\n**Touches:** `tools/sim/`\n**Needs Studio:** no\n**Depends on:** T-003, T-004\n");
        assert_eq!(t11.depends_on, vec!["T-003", "T-004"]);
    }

    #[test]
    fn worktree_studio_lease_blocks_slot_even_if_status_says_free() {
        let mut leases = HashMap::new();
        leases.insert("1".to_string(), "T-0xx".to_string());
        let plan = plan_wave(&kit_tasks(), &parse_status_md(STATUS), &HashSet::new(), &leases, "d");
        let t2 = plan.entries.iter().find(|e| e.task_id == "T-002").expect("T-002 planned");
        assert_eq!(t2.studio_slot.as_deref(), Some("2"));
        assert_eq!(t2.rojo_port, Some(34872));
        assert!(plan.warnings.iter().any(|w| w.contains("slot 1 is held by T-0xx")));
        leases.insert("2".to_string(), "T-0yy".to_string());
        let plan2 = plan_wave(&kit_tasks(), &parse_status_md(STATUS), &HashSet::new(), &leases, "d");
        assert!(plan2.held_back.iter().any(|h| h.task_id == "T-002" && h.reason.contains("STUDIO_SLOTS")));
    }

    #[test]
    fn branch_name_fallback_uses_slug() {
        let mut t = kit_tasks()[5].clone();
        t.branch = None;
        assert_eq!(branch_name_for(&t), "task/T-003-title-of-t-003");
    }
}
