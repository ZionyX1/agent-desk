//! Orchestration helpers for running the mech-agent-kit workflow (see `docs/PARALLEL.md` in the
//! game repo): a read-only task/STATUS.md parser with a deterministic dispatch-wave planner, and
//! a git worktree manager (one task = one branch = one worktree).

pub mod github;
pub mod review_guard;
pub mod summary;
pub mod tasks;
pub mod worktree;

pub use tasks::{
    load_repo_tasks, plan_wave, HeldBack, StatusBoard, TaskOwner, TaskSpec, WaveEntry, WavePlan,
};
pub use worktree::{linked_worktree_common_dir, WorktreeInfo};
