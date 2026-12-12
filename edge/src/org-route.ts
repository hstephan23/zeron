import type { Verified } from "./auth";
import type { Env } from "./env";
import { deviceParam, forward } from "./forward";
import { json } from "./http";
import {
  verifyOrgAccess,
  verifyOrgMemberAccess,
  type OrgAccessResult,
  type OrgMemberAccessResult
} from "./org-access";
import { orgRoomName } from "./org-policies";
import { runnerChatGate } from "./runner-access";

export {
  verifyOrgAccess,
  verifyOrgMemberAccess,
  type OrgAccessResult,
  type OrgMemberAccessResult
};

const ID_RE = /^[A-Za-z0-9_-]{1,128}$/;
const USER_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;

export const handleOrgRoute = async (
  request: Request,
  env: Env,
  auth: Verified,
  url: URL
): Promise<Response | undefined> => {
  const parts = url.pathname.split("/").filter(Boolean);
  if (parts[0] !== "org") return undefined;
  const orgId = parts[1];
  if (!orgId || !ID_RE.test(orgId)) return json({ error: "not_found" }, 404);
  if (parts[2] === "device") return undefined;

  if (!env.ORG_ROOMS) return json({ error: "unavailable" }, 503);

  const forwardOrg = (
    targetRequest: Request,
    path: string,
    search: string,
    isOrgAdmin: boolean
  ): Promise<Response> =>
    forward(env.ORG_ROOMS, orgRoomName(orgId), targetRequest, auth, path, search, undefined, undefined, undefined, {
      orgId,
      isOrgAdmin
    });

  if (parts.length === 3 && parts[2] === "ws") {
    if (auth.kind === "runner") return json({ error: "forbidden" }, 403);
    if (auth.orgId !== orgId) return json({ error: "forbidden" }, 403);
    if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
      return json({ error: "expected websocket" }, 426);
    }
    const access = await verifyOrgAccess(env, auth, orgId, false);
    if (access.denied) return access.denied;
    return forwardOrg(
      request,
      "/ws",
      `?orgId=${encodeURIComponent(orgId)}${deviceParam(url)}`,
      access.isAdmin
    );
  }

  if (parts.length === 3 && parts[2] === "policies") {
    if (request.method === "GET") {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, "/policies", "", access.isAdmin);
    }
    if (request.method === "PATCH") {
      const access = await verifyOrgAccess(env, auth, orgId, true);
      if (access.denied) return access.denied;
      return forwardOrg(request, "/policies", "", access.isAdmin);
    }
  }

  if (parts[2] === "shares") {
    if (parts.length === 3 && request.method === "GET") {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, "/shares", "", access.isAdmin);
    }

    if (parts.length === 4 && parts[3] === "children" && request.method === "POST") {
      if (auth.kind === "runner" && auth.orgId !== orgId) {
        return json({ error: "forbidden" }, 403);
      }
      const access = await verifyOrgAccess(env, auth, orgId, false, true);
      if (access.denied) return access.denied;
      if (auth.kind === "runner") {
        const rawText = await request.text();
        let parsed: Record<string, unknown> | null = null;
        try {
          parsed = JSON.parse(rawText) as Record<string, unknown>;
        } catch {
          return json({ error: "invalid" }, 400);
        }
        const parentChatId = typeof parsed?.parentChatId === "string" ? parsed.parentChatId : "";
        if (!ID_RE.test(parentChatId)) return json({ error: "invalid" }, 400);
        const admission = await runnerChatGate(env, auth, parentChatId);
        if (admission.refused) return admission.refused;
        const cloned = new Request(request.url, {
          method: request.method,
          headers: request.headers,
          body: rawText
        });
        return forwardOrg(cloned, "/shares/children", "", access.isAdmin);
      }
      return forwardOrg(request, "/shares/children", "", access.isAdmin);
    }

    const chatId = parts[3];
    if (parts.length === 4 && chatId && chatId !== "children" && ID_RE.test(chatId)) {
      if (request.method === "GET" || request.method === "PUT" || request.method === "DELETE") {
        const access = await verifyOrgAccess(env, auth, orgId, false);
        if (access.denied) return access.denied;
        return forwardOrg(request, `/shares/${chatId}`, "", access.isAdmin);
      }
    }

    if (parts.length === 5 && chatId && ID_RE.test(chatId) && parts[4] === "members" && request.method === "POST") {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, `/shares/${chatId}/members`, "", access.isAdmin);
    }

    const memberUserId = parts[5];
    if (
      parts.length === 6 &&
      chatId &&
      ID_RE.test(chatId) &&
      parts[4] === "members" &&
      memberUserId &&
      USER_ID_RE.test(memberUserId) &&
      request.method === "DELETE"
    ) {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, `/shares/${chatId}/members/${memberUserId}`, "", access.isAdmin);
    }
  }

  if (parts[2] === "notifications") {
    if (parts.length === 3 && request.method === "GET") {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, "/notifications", url.search, access.isAdmin);
    }
    const notifId = parts[3];
    if (parts.length === 5 && notifId && ID_RE.test(notifId) && parts[4] === "read" && request.method === "POST") {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, `/notifications/${notifId}/read`, "", access.isAdmin);
    }
  }

  return undefined;
};
