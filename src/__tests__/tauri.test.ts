import { beforeEach, describe, expect, it } from "vitest";
import { TAURI_COMMANDS, TAURI_EVENTS, type ComplianceStatus } from "@/types/ipc";
import {
  __resetMockBackend,
  invokeCommand,
  isTauriRuntime,
  listenEvent,
} from "@/lib/tauri";
import { computeAgentCleanupBreakdown } from "@/components/DeleteConfirmModal";

describe("Typed IPC & Mock Fallback Layer", () => {
  beforeEach(() => {
    __resetMockBackend();
  });

  it("detects non-Tauri runtime cleanly in Node / browser preview", () => {
    expect(isTauriRuntime()).toBe(false);
  });

  it("supports full Agent & Thread CRUD + Fork lifecycle", async () => {
    const initialAgents = await invokeCommand(TAURI_COMMANDS.LIST_AGENTS);
    expect(initialAgents.length).toBeGreaterThanOrEqual(1);

    const created = await invokeCommand(TAURI_COMMANDS.CREATE_AGENT, {
      input: {
        name: "Test Reviewer",
        avatar: "🔍|3",
        rolePrompt: "Review TypeScript PRs",
        backend: "claude_code",
        model: "sonnet",
        workspacePath: "/tmp/test-workspace",
        autoApproveReadonly: true,
        autonomousMode: false,
      },
    });
    expect(created.name).toBe("Test Reviewer");
    expect(created.memoryFilePath).toBe("/tmp/test-workspace/CLAUDE.md");
    expect(created.toolConfig.allowedTools).toEqual([]);

    const thread = await invokeCommand(TAURI_COMMANDS.CREATE_THREAD, {
      input: { agentId: created.id, title: "Initial Review" },
    });
    expect(thread.agentId).toBe(created.id);

    const forked = await invokeCommand(TAURI_COMMANDS.FORK_THREAD, {
      threadId: thread.id,
      title: "Review Branch B",
    });
    expect(forked.parentThreadId).toBe(thread.id);
    expect(forked.title).toBe("Review Branch B");
  });

  it("persists workspace memory and blocks credential file reads", async () => {
    const [agent] = await invokeCommand(TAURI_COMMANDS.LIST_AGENTS);

    const saved = await invokeCommand(TAURI_COMMANDS.WRITE_AGENT_MEMORY, {
      agentId: agent.id,
      content: "# CLAUDE.md\nAlways run unit tests.",
    });
    expect(saved.exists).toBe(true);
    expect(saved.fileName).toBe("CLAUDE.md");

    const loaded = await invokeCommand(TAURI_COMMANDS.READ_AGENT_MEMORY, {
      agentId: agent.id,
    });
    expect(loaded.content).toContain("Always run unit tests.");

    await expect(
      invokeCommand(TAURI_COMMANDS.READ_WORKSPACE_FILE, {
        agentId: agent.id,
        relativePath: ".env.credentials",
      }),
    ).rejects.toThrow(/Compliance Path Guard/i);
  });

  it("updates settings, emits compliance events, and toggles API-key banner above 5 runs/day", async () => {
    const received: ComplianceStatus[] = [];
    const unlisten = await listenEvent(
      TAURI_EVENTS.COMPLIANCE_UPDATED,
      (payload) => {
        received.push(payload);
      },
    );

    const current = await invokeCommand(TAURI_COMMANDS.GET_SETTINGS);
    expect(current.locale).toBe("en");
    expect(current.concurrencyCap).toBe(2);
    expect(current.dailyScheduleCap).toBe(5);

    const updated = await invokeCommand(TAURI_COMMANDS.UPDATE_SETTINGS, {
      settings: {
        ...current,
        locale: "th",
        dailyScheduleCap: 10,
      },
    });
    expect(updated.locale).toBe("th");
    expect(updated.dailyScheduleCap).toBe(10);

    const compliance = await invokeCommand(TAURI_COMMANDS.GET_COMPLIANCE_STATUS);
    expect(compliance.showApiKeyBanner).toBe(true);
    expect(received.length).toBeGreaterThanOrEqual(1);
    expect(received[received.length - 1].showApiKeyBanner).toBe(true);

    unlisten();
  });

  it("exports activity log as valid JSON", async () => {
    const json = await invokeCommand(TAURI_COMMANDS.EXPORT_ACTIVITY_LOG_JSON, {
      filter: null,
    });
    const parsed = JSON.parse(json) as unknown[];
    expect(Array.isArray(parsed)).toBe(true);
    expect(parsed.length).toBeGreaterThan(0);
  });

  it("supports agy backend models, quotas, and AGENTS.md memory resolution", async () => {
    const agyModels = await invokeCommand(TAURI_COMMANDS.LIST_BACKEND_MODELS, {
      backend: "agy",
    });
    expect(agyModels.length).toBeGreaterThan(0);

    const quotas = await invokeCommand(TAURI_COMMANDS.GET_BACKEND_QUOTAS);
    expect(quotas.some((q) => q.backend === "agy")).toBe(true);

    const agyAgent = await invokeCommand(TAURI_COMMANDS.CREATE_AGENT, {
      input: {
        name: "Agy Planner",
        avatar: "🧭|2",
        rolePrompt: "Plan changes",
        backend: "agy",
        model: agyModels[0],
        workspacePath: "/tmp/agy-ws",
      },
    });
    expect(agyAgent.backend).toBe("agy");
    expect(agyAgent.memoryFilePath).toBe("/tmp/agy-ws/AGENTS.md");
    expect(agyAgent.toolConfig.allowedTools).toEqual([]);
  });

  it("supports Shared Channels CRUD, canonical thread, and handoff resolution", async () => {
    const agents = await invokeCommand(TAURI_COMMANDS.LIST_AGENTS);
    expect(agents.length).toBeGreaterThanOrEqual(2);

    const channel = await invokeCommand(TAURI_COMMANDS.CREATE_CHANNEL, {
      input: {
        name: "design-review",
        description: "Multi-agent review room",
        agentIds: [agents[0].id, agents[1].id],
        requireHandoffApproval: true,
      },
    });
    expect(channel.name).toBe("design-review");
    expect(channel.agentIds).toHaveLength(2);

    const chanThread = await invokeCommand(TAURI_COMMANDS.GET_CHANNEL_THREAD, {
      channelId: channel.id,
    });
    expect(chanThread.kind).toBe("channel");
    expect(chanThread.channelId).toBe(channel.id);

    const updated = await invokeCommand(TAURI_COMMANDS.UPDATE_CHANNEL, {
      input: {
        id: channel.id,
        name: "arch-review",
        requireHandoffApproval: false,
      },
    });
    expect(updated.name).toBe("arch-review");
    expect(updated.requireHandoffApproval).toBe(false);

    const resolvedIds: string[] = [];
    const unlisten = await listenEvent(TAURI_EVENTS.STREAM, (evt) => {
      if (evt.type === "handoff_resolved") {
        resolvedIds.push(evt.requestId);
      }
    });

    await invokeCommand(TAURI_COMMANDS.RESPOND_CHANNEL_HANDOFF, {
      decision: {
        requestId: "ho-test-1",
        channelId: channel.id,
        approve: false,
      },
    });
    expect(resolvedIds).toContain("ho-test-1");
    unlisten();

    await invokeCommand(TAURI_COMMANDS.DELETE_CHANNEL, {
      channelId: channel.id,
    });
    const remaining = await invokeCommand(TAURI_COMMANDS.LIST_CHANNELS);
    expect(remaining.some((c) => c.id === channel.id)).toBe(false);
  });

  it("supports M3 MCP servers and workspace-only Skills CRUD", async () => {
    const added = await invokeCommand(TAURI_COMMANDS.ADD_MCP_SERVER, {
      input: {
        backend: "agy",
        name: "docs-mcp",
        transport: "stdio",
        commandOrUrl: "npx",
        args: ["-y", "docs-server"],
      },
    });
    expect(added.name).toBe("docs-mcp");
    expect(added.enabled).toBe(true);

    await invokeCommand(TAURI_COMMANDS.TOGGLE_MCP_SERVER, {
      backend: "agy",
      name: "docs-mcp",
      enabled: false,
    });
    const agyServers = await invokeCommand(TAURI_COMMANDS.LIST_MCP_SERVERS, {
      backend: "agy",
      workspacePath: null,
    });
    expect(agyServers.find((s) => s.name === "docs-mcp")?.enabled).toBe(false);

    await invokeCommand(TAURI_COMMANDS.REMOVE_MCP_SERVER, {
      backend: "agy",
      name: "docs-mcp",
      workspacePath: null,
    });
    const afterRemove = await invokeCommand(TAURI_COMMANDS.LIST_MCP_SERVERS, {
      backend: "agy",
      workspacePath: null,
    });
    expect(afterRemove.some((s) => s.name === "docs-mcp")).toBe(false);

    const [agent] = await invokeCommand(TAURI_COMMANDS.LIST_AGENTS);
    const savedSkill = await invokeCommand(TAURI_COMMANDS.SAVE_WORKSPACE_SKILL, {
      input: {
        agentId: agent.id,
        name: "release-checklist",
        content: "---\nname: release-checklist\ndescription: Pre-release checks\n---\n# Steps\n",
      },
    });
    expect(savedSkill.relativePath).toContain(".claude/skills/release-checklist/SKILL.md");

    const skillBody = await invokeCommand(TAURI_COMMANDS.READ_WORKSPACE_SKILL, {
      agentId: agent.id,
      relativePath: savedSkill.relativePath,
    });
    expect(skillBody).toContain("Pre-release checks");

    await invokeCommand(TAURI_COMMANDS.DELETE_WORKSPACE_SKILL, {
      agentId: agent.id,
      relativePath: savedSkill.relativePath,
    });
    const skillsAfter = await invokeCommand(TAURI_COMMANDS.LIST_WORKSPACE_SKILLS, {
      agentId: agent.id,
    });
    expect(skillsAfter.some((s) => s.relativePath === savedSkill.relativePath)).toBe(false);
  });

  it("supports M3 Scheduled Tasks, Inbox events, and Keychain API keys without exposing raw secrets", async () => {
    const [agent] = await invokeCommand(TAURI_COMMANDS.LIST_AGENTS);
    const inboxEvents: string[] = [];
    const unlisten = await listenEvent(TAURI_EVENTS.INBOX_UPDATED, (item) => {
      inboxEvents.push(item.id);
    });

    const sched = await invokeCommand(TAURI_COMMANDS.CREATE_SCHEDULE, {
      input: {
        name: "Nightly Audit",
        agentId: agent.id,
        prompt: "Check compliance tests",
        cronExpr: "0 2 * * *",
        enabled: true,
      },
    });
    expect(sched.name).toBe("Nightly Audit");

    const inboxItem = await invokeCommand(TAURI_COMMANDS.RUN_SCHEDULE_NOW, {
      scheduleId: sched.id,
    });
    expect(inboxEvents).toContain(inboxItem.id);

    await invokeCommand(TAURI_COMMANDS.MARK_INBOX_READ, {
      itemId: inboxItem.id,
    });
    const unread = await invokeCommand(TAURI_COMMANDS.LIST_INBOX, {
      unreadOnly: true,
    });
    expect(unread.some((i) => i.id === inboxItem.id)).toBe(false);

    await invokeCommand(TAURI_COMMANDS.MARK_ALL_INBOX_READ);
    const unreadAfterAll = await invokeCommand(TAURI_COMMANDS.LIST_INBOX, {
      unreadOnly: true,
    });
    expect(unreadAfterAll).toHaveLength(0);

    await invokeCommand(TAURI_COMMANDS.DELETE_SCHEDULE, {
      scheduleId: sched.id,
    });
    unlisten();

    // Keychain API key status never exposes raw secret material
    const secret = "sk-ant-test-super-secret-value";
    const status = await invokeCommand(TAURI_COMMANDS.SET_API_KEY, {
      provider: "anthropic",
      apiKey: secret,
    });
    expect(status.configured).toBe(true);
    expect(JSON.stringify(status)).not.toContain(secret);

    const statuses = await invokeCommand(TAURI_COMMANDS.LIST_API_KEY_STATUSES);
    expect(JSON.stringify(statuses)).not.toContain(secret);
    expect(statuses.find((s) => s.provider === "anthropic")?.configured).toBe(true);

    const deleted = await invokeCommand(TAURI_COMMANDS.DELETE_API_KEY, {
      provider: "anthropic",
    });
    expect(deleted.configured).toBe(false);
  });

  it("supports M4 Project CRUD and emits projects-updated events", async () => {
    const projectSnapshots: number[] = [];
    const unlisten = await listenEvent(TAURI_EVENTS.PROJECTS_UPDATED, (list) => {
      projectSnapshots.push(list.length);
    });

    const initial = await invokeCommand(TAURI_COMMANDS.LIST_PROJECTS);
    expect(initial.length).toBeGreaterThanOrEqual(1);
    expect(initial[0].name).toBe("Smart POS App");

    const created = await invokeCommand(TAURI_COMMANDS.CREATE_PROJECT, {
      input: {
        name: "Cafe Inventory",
        description: "Coffee bean stock tracker",
        workspacePath: "/tmp/cafe-inventory",
        projectPrompt: "Build a local inventory dashboard",
        sharedRules: "# Rules\n- Keep strict TypeScript",
        allowedBackends: ["claude_code", "agy"],
        leadBackend: "agy",
        leadModel: "gemini-4-neon-high",
        requireTeamPlanApproval: true,
        autoLaunch: false,
      },
    });
    expect(created.name).toBe("Cafe Inventory");
    expect(created.leadBackend).toBe("agy");
    expect(created.leadAgentId).toBeTruthy();
    expect(created.channelId).toBeTruthy();
    expect(created.requireTeamPlanApproval).toBe(true);

    const fetched = await invokeCommand(TAURI_COMMANDS.GET_PROJECT, {
      projectId: created.id,
    });
    expect(fetched.id).toBe(created.id);

    const updated = await invokeCommand(TAURI_COMMANDS.UPDATE_PROJECT, {
      input: {
        id: created.id,
        name: "Cafe Inventory Pro",
        sharedRules: "# Updated Rules\n- Run Vitest on every PR",
        allowedBackends: ["claude_code", "agy", "gemini_cli"],
        leadBackend: "claude_code",
        leadModel: "sonnet",
        requireTeamPlanApproval: false,
      },
    });
    expect(updated.name).toBe("Cafe Inventory Pro");
    expect(updated.leadBackend).toBe("claude_code");
    expect(updated.allowedBackends).toContain("gemini_cli");
    expect(updated.requireTeamPlanApproval).toBe(false);

    await invokeCommand(TAURI_COMMANDS.DELETE_PROJECT, {
      projectId: created.id,
    });
    const afterDelete = await invokeCommand(TAURI_COMMANDS.LIST_PROJECTS);
    expect(afterDelete.some((p) => p.id === created.id)).toBe(false);
    const channelsAfterDelete = await invokeCommand(TAURI_COMMANDS.LIST_CHANNELS);
    expect(channelsAfterDelete.some((c) => c.id === created.channelId)).toBe(false);
    const threadsAfterDelete = await invokeCommand(TAURI_COMMANDS.LIST_THREADS, {
      agentId: null,
    });
    expect(threadsAfterDelete.some((th) => th.channelId === created.channelId)).toBe(
      false,
    );
    expect(projectSnapshots.length).toBeGreaterThanOrEqual(3);

    unlisten();
  });

  it("supports M4 Team Plan proposal approval flow and auto-create mode", async () => {
    const proposedIds: string[] = [];
    const resolvedApproved: boolean[] = [];
    const unlisten = await listenEvent(TAURI_EVENTS.STREAM, (evt) => {
      if (evt.type === "team_plan_proposed") {
        proposedIds.push(evt.proposal.requestId);
      } else if (evt.type === "team_plan_resolved") {
        resolvedApproved.push(evt.approved);
      }
    });

    // Approval-gated project
    const gated = await invokeCommand(TAURI_COMMANDS.CREATE_PROJECT, {
      input: {
        name: "Gated POS",
        workspacePath: "/tmp/gated-pos",
        projectPrompt: "Build a POS checkout app",
        allowedBackends: ["claude_code", "agy"],
        leadBackend: "claude_code",
        leadModel: "sonnet",
        requireTeamPlanApproval: true,
        autoLaunch: false,
      },
    });

    const kickoffMsg = await invokeCommand(TAURI_COMMANDS.LAUNCH_PROJECT_LEAD, {
      projectId: gated.id,
      prompt: null,
    });
    expect(kickoffMsg.role).toBe("user");
    expect(proposedIds.length).toBe(1);

    const pending = await invokeCommand(TAURI_COMMANDS.LIST_PENDING_TEAM_PLANS, {
      projectId: gated.id,
    });
    expect(pending).toHaveLength(1);
    expect(pending[0].agents.length).toBeGreaterThanOrEqual(2);

    const createdSpecialists = await invokeCommand(
      TAURI_COMMANDS.RESPOND_TEAM_PLAN,
      {
        decision: {
          requestId: pending[0].requestId,
          projectId: gated.id,
          approve: true,
        },
      },
    );
    expect(createdSpecialists.length).toBeGreaterThanOrEqual(2);
    for (const specialist of createdSpecialists) {
      expect(gated.allowedBackends).toContain(specialist.backend);
    }

    const pendingAfter = await invokeCommand(
      TAURI_COMMANDS.LIST_PENDING_TEAM_PLANS,
      { projectId: gated.id },
    );
    expect(pendingAfter).toHaveLength(0);
    expect(resolvedApproved).toContain(true);

    const channel = await invokeCommand(TAURI_COMMANDS.GET_CHANNEL, {
      channelId: gated.channelId!,
    });
    expect(channel.agentIds.length).toBeGreaterThanOrEqual(3);

    // Auto-create mode (requireTeamPlanApproval: false + autoLaunch: true)
    const autoProject = await invokeCommand(TAURI_COMMANDS.CREATE_PROJECT, {
      input: {
        name: "Auto POS",
        workspacePath: "/tmp/auto-pos",
        projectPrompt: "Build an autonomous POS system",
        allowedBackends: ["claude_code", "agy"],
        leadBackend: "claude_code",
        requireTeamPlanApproval: false,
        autoLaunch: true,
      },
    });
    const autoPending = await invokeCommand(
      TAURI_COMMANDS.LIST_PENDING_TEAM_PLANS,
      { projectId: autoProject.id },
    );
    expect(autoPending).toHaveLength(0);
    const autoChannel = await invokeCommand(TAURI_COMMANDS.GET_CHANNEL, {
      channelId: autoProject.channelId!,
    });
    expect(autoChannel.agentIds.length).toBeGreaterThanOrEqual(3);

    unlisten();
  });

  it("supports M4 Cross-CLI Shared Skills CRUD and Sync All across all 3 directories", async () => {
    const ws = "/Users/demo/projects/smart-pos";
    const initial = await invokeCommand(TAURI_COMMANDS.LIST_SHARED_SKILLS, {
      workspacePath: ws,
    });
    expect(initial.length).toBeGreaterThanOrEqual(2);
    expect(initial.some((s) => !s.allClisSynced)).toBe(true);

    // Sync all unsynced skills to .agents/skills, .claude/skills, .gemini/skills
    const synced = await invokeCommand(TAURI_COMMANDS.SYNC_ALL_SHARED_SKILLS, {
      workspacePath: ws,
    });
    expect(synced.every((s) => s.allClisSynced)).toBe(true);
    for (const sk of synced) {
      expect(sk.syncedDirs).toContain(".agents/skills");
      expect(sk.syncedDirs).toContain(".claude/skills");
      expect(sk.syncedDirs).toContain(".gemini/skills");
    }

    // Save a new shared skill
    const created = await invokeCommand(TAURI_COMMANDS.SAVE_SHARED_SKILL, {
      input: {
        workspacePath: ws,
        slug: null,
        name: "PromptPay QR Spec",
        description: "EMVCo QR formatting rules",
        content: "# PromptPay QR\n- Verify CRC-16 checksum\n",
      },
    });
    expect(created.slug).toBe("promptpay-qr-spec");
    expect(created.allClisSynced).toBe(true);
    expect(created.syncedDirs).toHaveLength(3);

    // Delete shared skill
    await invokeCommand(TAURI_COMMANDS.DELETE_SHARED_SKILL, {
      workspacePath: ws,
      slug: created.slug,
    });
    const remaining = await invokeCommand(TAURI_COMMANDS.LIST_SHARED_SKILLS, {
      workspacePath: ws,
    });
    expect(remaining.some((s) => s.slug === created.slug)).toBe(false);
  });

  it("resumes a rate-limited agent via RESUME_RATE_LIMITED_AGENT", async () => {
    const agents = await invokeCommand(TAURI_COMMANDS.LIST_AGENTS);
    expect(agents.length).toBeGreaterThan(0);
    const target = agents[0];

    const statuses: string[] = [];
    const unlisten = await listenEvent(TAURI_EVENTS.AGENT_STATUS, (evt) => {
      if (evt.agentId === target.id) {
        statuses.push(evt.status);
      }
    });

    const resumed = await invokeCommand(
      TAURI_COMMANDS.RESUME_RATE_LIMITED_AGENT,
      { agentId: target.id },
    );
    expect(resumed.id).toBe(target.id);
    expect(resumed.status).toBe("idle");
    expect(resumed.rateLimitResetAt).toBeNull();
    expect(statuses).toContain("idle");

    unlisten();
  });

  it("DELETE_PROJECT with deleteAgents: true deletes exclusive agents and preserves shared agents", async () => {
    const existingAgents = await invokeCommand(TAURI_COMMANDS.LIST_AGENTS);
    // Workspace Coder is in #build-room (shared across channels)
    const sharedAgent = existingAgents.find((a) => a.id === "agent-coder-1")!;
    expect(sharedAgent).toBeTruthy();

    const project = await invokeCommand(TAURI_COMMANDS.CREATE_PROJECT, {
      input: {
        name: "Cleanup Demo Project",
        workspacePath: "/tmp/cleanup-demo",
        leadBackend: "claude_code",
        autoLaunch: false,
      },
    });
    expect(project.leadAgentId).toBeTruthy();
    expect(project.channelId).toBeTruthy();

    // Add an exclusive specialist and the shared agent into the project's linked channel
    const exclusiveSpecialist = await invokeCommand(TAURI_COMMANDS.CREATE_AGENT, {
      input: {
        name: "Exclusive Specialist",
        avatar: "🛠️|1",
        rolePrompt: "Project-only helper",
        backend: "agy",
        workspacePath: "/tmp/cleanup-demo",
      },
    });
    const directThread = await invokeCommand(TAURI_COMMANDS.CREATE_THREAD, {
      input: { agentId: exclusiveSpecialist.id, title: "Specialist Direct Chat" },
    });

    await invokeCommand(TAURI_COMMANDS.UPDATE_CHANNEL, {
      input: {
        id: project.channelId!,
        agentIds: [project.leadAgentId!, exclusiveSpecialist.id, sharedAgent.id],
      },
    });

    // Verify UI cleanup breakdown matches backend expectations
    const [allProjects, allChannels, allAgents] = await Promise.all([
      invokeCommand(TAURI_COMMANDS.LIST_PROJECTS),
      invokeCommand(TAURI_COMMANDS.LIST_CHANNELS),
      invokeCommand(TAURI_COMMANDS.LIST_AGENTS),
    ]);
    const breakdown = computeAgentCleanupBreakdown(
      { kind: "project", project },
      allProjects,
      allChannels,
      allAgents,
    );
    expect(breakdown.exclusiveAgents.map((a) => a.id).sort()).toEqual(
      [project.leadAgentId!, exclusiveSpecialist.id].sort(),
    );
    expect(breakdown.sharedAgents.map((a) => a.id)).toEqual([sharedAgent.id]);

    const deletedIds = await invokeCommand(TAURI_COMMANDS.DELETE_PROJECT, {
      projectId: project.id,
      deleteAgents: true,
    });
    expect([...deletedIds].sort()).toEqual(
      [project.leadAgentId!, exclusiveSpecialist.id].sort(),
    );

    const remainingAgents = await invokeCommand(TAURI_COMMANDS.LIST_AGENTS);
    expect(remainingAgents.some((a) => a.id === project.leadAgentId)).toBe(false);
    expect(remainingAgents.some((a) => a.id === exclusiveSpecialist.id)).toBe(false);
    expect(remainingAgents.some((a) => a.id === sharedAgent.id)).toBe(true);

    const remainingThreads = await invokeCommand(TAURI_COMMANDS.LIST_THREADS, {
      agentId: null,
    });
    expect(remainingThreads.some((th) => th.id === directThread.id)).toBe(false);
    expect(remainingThreads.some((th) => th.channelId === project.channelId)).toBe(
      false,
    );
  });

  it("DELETE_PROJECT with deleteAgents: false keeps all agents", async () => {
    const project = await invokeCommand(TAURI_COMMANDS.CREATE_PROJECT, {
      input: {
        name: "Keep Agents Project",
        workspacePath: "/tmp/keep-agents",
        leadBackend: "claude_code",
        autoLaunch: false,
      },
    });

    const deletedIds = await invokeCommand(TAURI_COMMANDS.DELETE_PROJECT, {
      projectId: project.id,
      deleteAgents: false,
    });
    expect(deletedIds).toEqual([]);

    const remainingAgents = await invokeCommand(TAURI_COMMANDS.LIST_AGENTS);
    expect(remainingAgents.some((a) => a.id === project.leadAgentId)).toBe(true);
  });

  it("DELETE_CHANNEL with deleteAgents: true deletes exclusive agents while keeping agents shared with other channels or projects", async () => {
    const exclusiveAgent = await invokeCommand(TAURI_COMMANDS.CREATE_AGENT, {
      input: {
        name: "Channel Only Bot",
        avatar: "🤖|3",
        rolePrompt: "Only belongs to temp channel",
        backend: "claude_code",
        workspacePath: "/tmp/temp-chan",
      },
    });
    const directThread = await invokeCommand(TAURI_COMMANDS.CREATE_THREAD, {
      input: { agentId: exclusiveAgent.id, title: "Bot Direct Thread" },
    });

    // agent-coder-1 is in #build-room; agent-pos-lead-1 is leadAgentId of Smart POS App
    const tempChannel = await invokeCommand(TAURI_COMMANDS.CREATE_CHANNEL, {
      input: {
        name: "temp-collab",
        description: "Temporary room",
        agentIds: [exclusiveAgent.id, "agent-coder-1", "agent-pos-lead-1"],
        requireHandoffApproval: false,
      },
    });

    // Verify UI cleanup breakdown for channel
    const [allProjects, allChannels, allAgents] = await Promise.all([
      invokeCommand(TAURI_COMMANDS.LIST_PROJECTS),
      invokeCommand(TAURI_COMMANDS.LIST_CHANNELS),
      invokeCommand(TAURI_COMMANDS.LIST_AGENTS),
    ]);
    const breakdown = computeAgentCleanupBreakdown(
      { kind: "channel", channel: tempChannel },
      allProjects,
      allChannels,
      allAgents,
    );
    expect(breakdown.exclusiveAgents.map((a) => a.id)).toEqual([
      exclusiveAgent.id,
    ]);
    expect(breakdown.sharedAgents.map((a) => a.id).sort()).toEqual(
      ["agent-coder-1", "agent-pos-lead-1"].sort(),
    );

    const deletedIds = await invokeCommand(TAURI_COMMANDS.DELETE_CHANNEL, {
      channelId: tempChannel.id,
      deleteAgents: true,
    });
    expect(deletedIds).toEqual([exclusiveAgent.id]);

    const remainingAgents = await invokeCommand(TAURI_COMMANDS.LIST_AGENTS);
    expect(remainingAgents.some((a) => a.id === exclusiveAgent.id)).toBe(false);
    expect(remainingAgents.some((a) => a.id === "agent-coder-1")).toBe(true);
    expect(remainingAgents.some((a) => a.id === "agent-pos-lead-1")).toBe(true);

    const remainingThreads = await invokeCommand(TAURI_COMMANDS.LIST_THREADS, {
      agentId: null,
    });
    expect(remainingThreads.some((th) => th.id === directThread.id)).toBe(false);
  });

  it("DELETE_CHANNEL with deleteAgents: false keeps all member agents", async () => {
    const exclusiveAgent = await invokeCommand(TAURI_COMMANDS.CREATE_AGENT, {
      input: {
        name: "Preserved Member",
        avatar: "✨|2",
        rolePrompt: "Should remain after channel delete",
        backend: "agy",
        workspacePath: "/tmp/keep-member",
      },
    });
    const tempChannel = await invokeCommand(TAURI_COMMANDS.CREATE_CHANNEL, {
      input: {
        name: "ephemeral-room",
        agentIds: [exclusiveAgent.id],
      },
    });

    const deletedIds = await invokeCommand(TAURI_COMMANDS.DELETE_CHANNEL, {
      channelId: tempChannel.id,
      deleteAgents: false,
    });
    expect(deletedIds).toEqual([]);

    const remainingAgents = await invokeCommand(TAURI_COMMANDS.LIST_AGENTS);
    expect(remainingAgents.some((a) => a.id === exclusiveAgent.id)).toBe(true);
  });
});
