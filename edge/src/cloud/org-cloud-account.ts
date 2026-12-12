import type { VaultCaller } from "../../vault/src/api";
import { AUTH_USER_HEADER } from "../env";
import type { RunnerReach } from "../registry-runner";
import {
  CloudAccountBase,
  type CloudCaller,
  type CloudResult,
  type CloudSessionView,
  type EnrollRequest,
  type RepoInput,
  type SessionRecord,
  type TokenRequest
} from "./cloud-account";
import {
  creditsOf,
  listSandboxes,
  listUsage,
  monthEnd,
  monthKey,
  monthStart,
  roundDollars,
  secondsPerCredit,
  sizeMultiplier,
  unmeteredCredits
} from "./metering";
import {
  AWAKE_STATES,
  ORG_CLOUD_USER_ID,
  isOrgCloudDevice,
  newOrgCloudDeviceId,
  type CloudScope
} from "./policy";
import type { SandboxMachine } from "./sandbox-provider";
import type { AccountRef } from "./stripe";

export interface OrgMemberUsageEntry {
  readonly userId: string;
  readonly credits: number;
  readonly seconds: number;
  readonly dollars: number;
  readonly sessions: number;
  readonly cap: number | null;
  readonly remainingCap: number | null;
  readonly capExceeded: boolean;
}

export interface OrgMembersUsageView {
  readonly month: string;
  readonly orgCap: number | null;
  readonly totalCredits: number;
  readonly members: readonly OrgMemberUsageEntry[];
}

export interface OrgMemberCapStatus {
  readonly month: string;
  readonly credits: number;
  readonly cap: number | null;
  readonly remainingCap: number | null;
  readonly capExceeded: boolean;
}

const ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

const round2 = (value: number): number => Math.round(value * 100) / 100;

const dayOf = (ms: number): string => new Date(ms).toISOString().slice(0, 10);

const orgFail = <T>(status: number, error: string, message: string): CloudResult<T> => ({
  ok: false,
  status,
  error,
  message
});

export class OrgCloudAccount extends CloudAccountBase {
  protected override cloudScope(): CloudScope {
    return "org";
  }

  protected override newDeviceId(): string {
    return newOrgCloudDeviceId();
  }

  protected override indexUserId(): string {
    return ORG_CLOUD_USER_ID;
  }

  protected override sessionUserId(s?: SessionRecord): string {
    return s?.ownerUserId ?? s?.createdByUserId ?? "";
  }

  protected override matches(caller: CloudCaller): boolean {
    return this.acct.orgId === caller.orgId;
  }

  protected override bind(caller: CloudCaller): boolean {
    if (this.acct.orgId === undefined) {
      this.acct.orgId = caller.orgId;
      this.acct.userId = ORG_CLOUD_USER_ID;
      return true;
    }
    return this.acct.orgId === caller.orgId;
  }

  protected override vaultCaller(caller: { readonly orgId: string; readonly userId: string }): VaultCaller {
    return { userId: caller.userId, orgId: caller.orgId, kind: "user", scope: "org" };
  }

  protected override checkoutAccountRef(caller: CloudCaller): AccountRef {
    return { orgId: caller.orgId, userId: ORG_CLOUD_USER_ID, scope: "org" };
  }

  protected override decorateSessionView(s: SessionRecord, view: CloudSessionView): CloudSessionView {
    return {
      ...view,
      createdByUserId: s.createdByUserId ?? s.ownerUserId ?? ORG_CLOUD_USER_ID,
      scope: "org"
    };
  }

  protected override ensureExtraTables(sql: SqlStorage): void {
    sql.exec(`CREATE TABLE IF NOT EXISTS member_sessions (
      chat_id TEXT PRIMARY KEY,
      created_by_user_id TEXT NOT NULL,
      created_at INTEGER NOT NULL
    )`);
    sql.exec(`CREATE TABLE IF NOT EXISTS member_sandboxes (
      provider TEXT NOT NULL,
      sandbox_id TEXT NOT NULL,
      chat_id TEXT,
      created_by_user_id TEXT NOT NULL,
      created_at INTEGER NOT NULL,
      PRIMARY KEY (provider, sandbox_id)
    )`);
    sql.exec(`CREATE TABLE IF NOT EXISTS member_caps (
      user_id TEXT PRIMARY KEY,
      monthly_credit_cap REAL NOT NULL,
      updated_by TEXT NOT NULL,
      updated_at INTEGER NOT NULL
    )`);
  }

  protected override initSessionOwnership(caller: CloudCaller, s: SessionRecord, parentChatId?: string): void {
    const parent = parentChatId ? this.sessions.get(parentChatId) : undefined;
    const creator = parent?.createdByUserId ?? parent?.ownerUserId ?? caller.userId;
    const owner = parent?.ownerUserId ?? parent?.createdByUserId ?? caller.userId;
    s.createdByUserId = creator;
    s.ownerUserId = owner;
    this.sql().exec(
      "INSERT OR IGNORE INTO member_sessions (chat_id, created_by_user_id, created_at) VALUES (?, ?, ?)",
      s.chatId,
      creator,
      s.createdAt
    );
  }

  protected override onSessionDropped(chatId: string): void {
    this.sql().exec("DELETE FROM member_sessions WHERE chat_id = ?", chatId);
  }

  protected override onSandboxRecorded(s: SessionRecord, provider: string, sandboxId: string, createdAt: number): void {
    const creator = s.createdByUserId ?? s.ownerUserId ?? ORG_CLOUD_USER_ID;
    this.sql().exec(
      `INSERT OR IGNORE INTO member_sandboxes (provider, sandbox_id, chat_id, created_by_user_id, created_at)
       VALUES (?, ?, ?, ?, ?)`,
      provider,
      sandboxId,
      s.chatId,
      creator,
      createdAt
    );
  }

  protected override enrollMatches(req: EnrollRequest, s: SessionRecord): boolean {
    if (this.acct.orgId !== req.orgId) return false;
    return (
      req.userId === s.ownerUserId ||
      req.userId === s.createdByUserId ||
      (s.enrolledUserId !== undefined && req.userId === s.enrolledUserId)
    );
  }

  protected override tokenMatches(req: TokenRequest, s: SessionRecord): boolean {
    if (this.acct.orgId !== req.orgId) return false;
    return req.userId === s.ownerUserId || (s.enrolledUserId !== undefined && req.userId === s.enrolledUserId);
  }

  protected override tokenUserId(req: TokenRequest, s: SessionRecord): string {
    return s.ownerUserId ?? req.userId;
  }

  protected override ownsSweptDevice(deviceId: string): boolean {
    return isOrgCloudDevice(deviceId);
  }

  protected override sweepUserIds(): string[] {
    return [...new Set([...this.sessions.values()].map((s) => this.sessionUserId(s)).filter(Boolean))];
  }

  protected override async claimDeviceRoom(deviceId: string, userId: string): Promise<void> {
    await super.claimDeviceRoom(deviceId, userId);
    if (!this.acct.orgId) return;
    try {
      const res = await this.env.DEVICE_ROOMS.get(
        this.env.DEVICE_ROOMS.idFromName(`d3/${this.acct.orgId}/${deviceId}`)
      ).fetch(new Request("https://device/claim", { method: "POST", headers: { [AUTH_USER_HEADER]: userId } }));
      if (!res.ok) console.warn("org cloud: d3 device room claim failed", deviceId, res.status);
    } catch (e) {
      console.warn("org cloud: d3 device room claim threw", deviceId, String(e));
    }
  }

  private enforceSpendLimits(userId: string, orgCap: number | null, now = Date.now()): CloudResult<never> | undefined {
    if (this.balance(now) <= 0) return this.outOfCredits();
    const cap = this.memberCapStatus(userId, orgCap, now);
    if (cap.capExceeded) {
      return orgFail(
        402,
        "member_spend_cap_exceeded",
        `Your monthly organization Cloud spend cap (${cap.cap} credits) has been reached.`
      );
    }
    return undefined;
  }

  async orgCreateSession(
    caller: CloudCaller,
    chatId: string,
    spaceId: string,
    repo: RepoInput,
    edgeUrl: string,
    options: {
      readonly baseBranch?: string;
      readonly parentChatId?: string;
      readonly reach?: RunnerReach;
      readonly orgCap?: number | null;
    } = {}
  ): Promise<CloudResult<CloudSessionView>> {
    const off = this.accountOf(caller);
    if (off) return off;
    const existing = this.sessions.get(chatId);
    if (existing) return this.okSession(existing);
    const blocked = this.enforceSpendLimits(caller.userId, options.orgCap ?? null);
    if (blocked) return blocked;
    return super.createSession(
      caller,
      chatId,
      spaceId,
      repo,
      edgeUrl,
      options.baseBranch,
      options.parentChatId,
      options.reach
    );
  }

  async orgWakeSession(
    caller: CloudCaller,
    chatId: string,
    options: { readonly machine?: SandboxMachine; readonly wake?: boolean; readonly orgCap?: number | null } = {}
  ): Promise<CloudResult<CloudSessionView>> {
    const s = this.session(caller, chatId);
    if ("ok" in s) return s;
    if (options.wake !== false && !s.pendingDelete && s.state !== "deleting") {
      const blocked = this.enforceSpendLimits(caller.userId, options.orgCap ?? null);
      if (blocked) return blocked;
    }
    return super.wakeSession(caller, chatId, {
      ...(options.machine !== undefined ? { machine: options.machine } : {}),
      ...(options.wake !== undefined ? { wake: options.wake } : {})
    });
  }

  async orgRetrySession(
    caller: CloudCaller,
    chatId: string,
    edgeUrl: string,
    options: { readonly machine?: SandboxMachine; readonly orgCap?: number | null } = {}
  ): Promise<CloudResult<CloudSessionView>> {
    const s = this.session(caller, chatId);
    if ("ok" in s) return s;
    const blocked = this.enforceSpendLimits(caller.userId, options.orgCap ?? null);
    if (blocked) return blocked;
    return super.retrySession(caller, chatId, edgeUrl, options.machine);
  }

  async orgDeleteSession(
    caller: CloudCaller,
    chatId: string,
    options: { readonly isAdmin?: boolean } = {}
  ): Promise<CloudResult<CloudSessionView>> {
    const s = this.session(caller, chatId);
    if ("ok" in s) return s;
    if (caller.deviceId === undefined) {
      const owner = s.createdByUserId ?? s.ownerUserId;
      if (options.isAdmin !== true && owner !== caller.userId) {
        return orgFail(403, "forbidden", "Only the session creator or an organization admin can delete this session.");
      }
    }
    return this.beginDelete(caller, s);
  }

  memberCapStatus(userId: string, orgCap: number | null, now = Date.now()): OrgMemberCapStatus {
    const month = monthKey(now);
    const usage = this.computeMemberUsage(month, orgCap, [userId], now);
    const entry = usage.members.find((m) => m.userId === userId);
    const cap = entry?.cap ?? orgCap;
    const credits = entry?.credits ?? 0;
    return {
      month,
      credits,
      cap,
      remainingCap: cap === null ? null : round2(Math.max(0, cap - credits)),
      capExceeded: cap !== null && credits >= cap
    };
  }

  memberUsage(
    caller: CloudCaller,
    month: string,
    orgCap: number | null,
    memberIds: readonly string[] = [],
    now = Date.now()
  ): CloudResult<OrgMembersUsageView> {
    if (this.acct.orgId !== undefined && !this.matches(caller)) return orgFail(403, "forbidden", "Not your Cloud.");
    return { ok: true, value: this.computeMemberUsage(month, orgCap, memberIds, now) };
  }

  setMemberCap(
    caller: CloudCaller,
    targetUserId: string,
    monthlyCreditCap: number | null,
    orgCap: number | null,
    month: string,
    memberIds: readonly string[] = [],
    now = Date.now()
  ): CloudResult<OrgMembersUsageView> {
    if (!this.bind(caller)) return orgFail(403, "forbidden", "Not your Cloud.");
    if (!ID_RE.test(targetUserId)) return orgFail(400, "bad_request", "Malformed userId.");
    if (
      monthlyCreditCap !== null &&
      (typeof monthlyCreditCap !== "number" || !Number.isFinite(monthlyCreditCap) || monthlyCreditCap < 0)
    ) {
      return orgFail(400, "bad_request", "monthlyCreditCap must be a non-negative number or null.");
    }
    const sql = this.sql();
    if (monthlyCreditCap === null) {
      sql.exec("DELETE FROM member_caps WHERE user_id = ?", targetUserId);
    } else {
      sql.exec(
        `INSERT INTO member_caps (user_id, monthly_credit_cap, updated_by, updated_at)
         VALUES (?, ?, ?, ?)
         ON CONFLICT (user_id) DO UPDATE SET
           monthly_credit_cap = excluded.monthly_credit_cap,
           updated_by = excluded.updated_by,
           updated_at = excluded.updated_at`,
        targetUserId,
        monthlyCreditCap,
        caller.userId,
        now
      );
    }
    const ids = memberIds.includes(targetUserId) ? memberIds : [...memberIds, targetUserId];
    return { ok: true, value: this.computeMemberUsage(month, orgCap, ids, now) };
  }

  async reassignUserSessions(
    oldUserId: string,
    newOwnerUserId: string
  ): Promise<{ readonly reassigned: number; readonly chatIds: readonly string[]; readonly deviceIds: readonly string[] }> {
    const orgId = this.acct.orgId;
    if (!orgId || !oldUserId || !newOwnerUserId || oldUserId === newOwnerUserId) {
      return { reassigned: 0, chatIds: [], deviceIds: [] };
    }
    const chatIds: string[] = [];
    const deviceIds: string[] = [];
    for (const s of this.sessions.values()) {
      const currentOwner = s.ownerUserId ?? s.createdByUserId;
      if (currentOwner !== oldUserId) continue;
      if (!s.createdByUserId) s.createdByUserId = oldUserId;
      s.ownerUserId = newOwnerUserId;
      await this.saveSession(s);
      chatIds.push(s.chatId);
      deviceIds.push(s.deviceId);
      const transferBody = JSON.stringify({ newOwnerUserId, oldOwnerUserId: oldUserId });
      for (const roomName of [`d2/${s.deviceId}`, `d3/${orgId}/${s.deviceId}`]) {
        await this.env.DEVICE_ROOMS.get(this.env.DEVICE_ROOMS.idFromName(roomName))
          .fetch(
            new Request("https://device/transfer-owner", {
              method: "POST",
              headers: { "content-type": "application/json" },
              body: transferBody
            })
          )
          .catch((e: unknown) => console.warn("org cloud: device transfer failed", roomName, String(e)));
      }
      await this.env.CHAT_ROOMS.get(this.env.CHAT_ROOMS.idFromName(`chat2/${s.chatId}`))
        .fetch(
          new Request("https://chat/transfer-owner", {
            method: "POST",
            headers: { "content-type": "application/json" },
            body: transferBody
          })
        )
        .catch((e: unknown) => console.warn("org cloud: chat transfer failed", s.chatId, String(e)));
      if (s.reach === "isolated") {
        await this.pushReach(s.deviceId, "isolated", newOwnerUserId);
      }
    }
    return { reassigned: chatIds.length, chatIds, deviceIds };
  }

  private computeMemberUsage(
    month: string,
    orgCap: number | null,
    memberIds: readonly string[],
    now: number
  ): OrgMembersUsageView {
    const sql = this.sql();
    const rate = this.rate();
    const startMs = monthStart(month);
    const endMs = monthEnd(month);
    const startDay = dayOf(startMs);
    const endDay = dayOf(endMs);

    const caps = new Map<string, number>();
    for (const row of sql.exec<{ user_id: string; monthly_credit_cap: number }>(
      "SELECT user_id, monthly_credit_cap FROM member_caps"
    )) {
      caps.set(row.user_id, row.monthly_credit_cap);
    }

    const sessionCreator = new Map<string, string>();
    const accMap = new Map<string, { credits: number; seconds: number; dollars: number; chatIds: Set<string> }>();
    const ensure = (userId: string) => {
      let acc = accMap.get(userId);
      if (!acc) {
        acc = { credits: 0, seconds: 0, dollars: 0, chatIds: new Set() };
        accMap.set(userId, acc);
      }
      return acc;
    };

    for (const uid of memberIds) ensure(uid);
    for (const uid of caps.keys()) ensure(uid);

    for (const row of sql.exec<{ chat_id: string; created_by_user_id: string; created_at: number }>(
      "SELECT chat_id, created_by_user_id, created_at FROM member_sessions"
    )) {
      sessionCreator.set(row.chat_id, row.created_by_user_id);
      if (row.created_at >= startMs && row.created_at < endMs) {
        ensure(row.created_by_user_id).chatIds.add(row.chat_id);
      }
    }

    const sandboxOwner = new Map<string, string>();
    const sandboxChat = new Map<string, string>();
    const sandboxes = listSandboxes(sql);
    const sandboxSizes = new Map<string, string>();
    for (const sb of sandboxes) {
      sandboxSizes.set(sb.sandboxId, sb.type);
      const key = `${sb.provider}/${sb.sandboxId}`;
      if (sb.chatId) {
        sandboxChat.set(key, sb.chatId);
        const owner = sessionCreator.get(sb.chatId);
        if (owner) sandboxOwner.set(key, owner);
      }
    }
    for (const row of sql.exec<{ provider: string; sandbox_id: string; chat_id: string | null; created_by_user_id: string }>(
      "SELECT provider, sandbox_id, chat_id, created_by_user_id FROM member_sandboxes"
    )) {
      const key = `${row.provider}/${row.sandbox_id}`;
      sandboxOwner.set(key, row.created_by_user_id);
      if (row.chat_id) sandboxChat.set(key, row.chat_id);
    }

    for (const s of this.sessions.values()) {
      const uid = s.createdByUserId ?? s.ownerUserId;
      if (uid && s.createdAt >= startMs && s.createdAt < endMs) {
        ensure(uid).chatIds.add(s.chatId);
      }
    }

    let totalCredits = 0;
    for (const row of listUsage(sql)) {
      if (row.day < startDay || row.day >= endDay) continue;
      const credits = creditsOf(row.seconds, secondsPerCredit(row.day, rate));
      totalCredits += credits;
      const key = `${row.provider}/${row.sandboxId}`;
      const owner = sandboxOwner.get(key);
      if (owner) {
        const acc = ensure(owner);
        acc.credits += credits;
        acc.seconds += row.seconds;
        acc.dollars += row.dollars;
        const chatId = sandboxChat.get(key);
        if (chatId) acc.chatIds.add(chatId);
      }
    }

    for (const s of this.sessions.values()) {
      if (!AWAKE_STATES.has(s.state)) continue;
      const since = Math.max(s.awakeSince ?? now, this.acct.lastReconcileAt ?? 0, startMs);
      const until = Math.min(now, endMs);
      if (until <= since) continue;
      const type = s.machine ?? (s.sandboxId ? sandboxSizes.get(s.sandboxId) : this.acct.machine);
      const liveCredits = unmeteredCredits(since, until, sizeMultiplier(type), rate);
      totalCredits += liveCredits;
      const owner = s.createdByUserId ?? s.ownerUserId;
      if (owner) {
        const acc = ensure(owner);
        acc.credits += liveCredits;
        acc.chatIds.add(s.chatId);
      }
    }

    const members: OrgMemberUsageEntry[] = [...accMap.entries()]
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([userId, acc]) => {
        const credits = round2(acc.credits);
        const cap = caps.get(userId) ?? orgCap;
        const remainingCap = cap === null ? null : round2(Math.max(0, cap - credits));
        return {
          userId,
          credits,
          seconds: Math.round(acc.seconds),
          dollars: roundDollars(acc.dollars),
          sessions: acc.chatIds.size,
          cap,
          remainingCap,
          capExceeded: cap !== null && credits >= cap
        };
      });

    return {
      month,
      orgCap,
      totalCredits: round2(totalCredits),
      members
    };
  }
}
