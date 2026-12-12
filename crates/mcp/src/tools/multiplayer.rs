use serde::Deserialize;
use serde_json::{Value, json};
use zeron_proto::{OrgPolicies, OrgShareRole, SessionComment, ShareRole, ShareSummary, SubscriptionState};
use zeron_rpc::RpcError;

use super::{ToolDef, Tools};
use crate::zeron::short;

pub(super) const LIST_SHARED_CHATS: &str = "list_shared_chats";
pub(super) const READ_TEAM_NOTES: &str = "read_team_notes";
pub(super) const GET_ORG_POLICIES: &str = "get_org_policies";

pub(super) const NAMES: [&str; 3] = [LIST_SHARED_CHATS, READ_TEAM_NOTES, GET_ORG_POLICIES];

const MAX_LIMIT: usize = 100;
const DEFAULT_LIMIT: usize = 50;

pub(super) fn catalog() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: LIST_SHARED_CHATS,
            description: "Read-only list of shared chats visible to you in the active org (shared with you or org-wide), with role, hostKind, and frozen state.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "filter": {
                        "type": "string",
                        "enum": ["all", "shared_with_me", "org_wide"],
                        "default": "all",
                        "description": "all (default), shared_with_me (explicit non-owner shares with orgRole none), or org_wide (orgRole != none)."
                    },
                    "role": {
                        "type": "string",
                        "enum": ["owner", "driver", "viewer"],
                        "description": "Optional filter by your effective share role."
                    },
                    "include_frozen": {
                        "type": "boolean",
                        "default": true,
                        "description": "Include frozen shares (default true)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "default": 50
                    }
                }
            }),
        },
        ToolDef {
            name: READ_TEAM_NOTES,
            description: "Read-only inspection of human-only Team Notes on a shared chat (by id, unique id prefix, or exact title). Agents cannot post, edit, or delete notes.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "chat": {
                        "type": "string",
                        "description": "Shared chat id, unique id prefix, or exact title."
                    },
                    "after_seq": {
                        "type": "integer",
                        "minimum": 0,
                        "default": 0,
                        "description": "Only return notes with seq > after_seq (default 0)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "default": 50
                    },
                    "include_deleted": {
                        "type": "boolean",
                        "default": false,
                        "description": "Include deleted notes (default false)."
                    }
                },
                "required": ["chat"]
            }),
        },
        ToolDef {
            name: GET_ORG_POLICIES,
            description: "Read-only summary of the active organization's sharing, local-host, vault lease, and Org Cloud policies.",
            input_schema: json!({
                "type": "object",
                "properties": {}
            }),
        },
    ]
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ListSharedChatsArgs {
    filter: Option<String>,
    role: Option<String>,
    include_frozen: Option<bool>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct ReadTeamNotesArgs {
    chat: String,
    #[serde(default)]
    after_seq: u64,
    limit: Option<usize>,
    #[serde(default)]
    include_deleted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShareFilter {
    All,
    SharedWithMe,
    OrgWide,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrgPoliciesReply {
    #[serde(default)]
    org_id: Option<String>,
    #[serde(default)]
    state: SubscriptionState,
    #[serde(default)]
    policies: OrgPolicies,
}

fn plain(error: RpcError) -> String {
    match error {
        RpcError::Failed(message) => message,
        RpcError::PermissionDenied(message) => format!("permission denied: {message}"),
        RpcError::UnknownMethod(_) => {
            "This Zeron doesn't support org multiplayer inspection yet; update Zeron to use it."
                .into()
        }
        other => other.to_string(),
    }
}

fn parse_filter(raw: Option<&str>) -> Result<ShareFilter, String> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None | Some("all") => Ok(ShareFilter::All),
        Some("shared_with_me") => Ok(ShareFilter::SharedWithMe),
        Some("org_wide") => Ok(ShareFilter::OrgWide),
        Some(other) => Err(format!(
            "unknown filter {other:?}; expected \"all\", \"shared_with_me\", or \"org_wide\""
        )),
    }
}

fn parse_role(raw: Option<&str>) -> Result<Option<ShareRole>, String> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some("owner") => Ok(Some(ShareRole::Owner)),
        Some("driver") => Ok(Some(ShareRole::Driver)),
        Some("viewer") => Ok(Some(ShareRole::Viewer)),
        Some(other) => Err(format!(
            "unknown role {other:?}; expected \"owner\", \"driver\", or \"viewer\""
        )),
    }
}

fn resolve_share_in<'a>(
    shares: &'a [ShareSummary],
    key: &str,
) -> Result<Option<&'a ShareSummary>, String> {
    if let Some(exact) = shares.iter().find(|s| s.chat_id == key) {
        return Ok(Some(exact));
    }
    let by_prefix: Vec<&ShareSummary> = shares
        .iter()
        .filter(|s| s.chat_id.starts_with(key))
        .collect();
    if let [one] = by_prefix.as_slice() {
        return Ok(Some(*one));
    }
    let by_title: Vec<&ShareSummary> = shares
        .iter()
        .filter(|s| !s.title.trim().is_empty() && s.title.trim().eq_ignore_ascii_case(key))
        .collect();
    if let [one] = by_title.as_slice() {
        return Ok(Some(*one));
    }
    if by_prefix.len() > 1 {
        return Err(format!(
            "{} shared chats start with {key:?}; be more specific: {}",
            by_prefix.len(),
            by_prefix
                .iter()
                .map(|s| short(&s.chat_id))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if by_title.len() > 1 {
        return Err(format!(
            "{} shared chats are titled {key:?}; use an id: {}",
            by_title.len(),
            by_title
                .iter()
                .map(|s| short(&s.chat_id))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Ok(None)
}

impl Tools {
    pub(super) async fn multiplayer(&self, tool: &str, args: Value) -> Result<Value, String> {
        let normalized = if args.is_null() { json!({}) } else { args };
        match tool {
            LIST_SHARED_CHATS => {
                let parsed: ListSharedChatsArgs =
                    serde_json::from_value(normalized).map_err(|e| format!("invalid arguments: {e}"))?;
                self.list_shared_chats(parsed).await
            }
            READ_TEAM_NOTES => {
                let parsed: ReadTeamNotesArgs =
                    serde_json::from_value(normalized).map_err(|e| format!("invalid arguments: {e}"))?;
                self.read_team_notes(parsed).await
            }
            GET_ORG_POLICIES => {
                if !normalized.is_object() {
                    return Err("invalid arguments: expected an object".into());
                }
                self.get_org_policies().await
            }
            other => Err(format!("unknown tool: {other}")),
        }
    }

    async fn list_shared_chats(&self, args: ListSharedChatsArgs) -> Result<Value, String> {
        if self.zeron.origin().side_chats_only {
            return Err("shared sessions are outside a side-chat agent's scope".into());
        }
        let filter = parse_filter(args.filter.as_deref())?;
        let role = parse_role(args.role.as_deref())?;
        let include_frozen = args.include_frozen.unwrap_or(true);
        let limit = args.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);

        let feed = self.zeron.shared_chats_feed().await.map_err(plain)?;
        let chats: Vec<ShareSummary> = feed
            .shares
            .into_iter()
            .filter(|share| match filter {
                ShareFilter::All => true,
                ShareFilter::SharedWithMe => {
                    share.org_role == OrgShareRole::None && share.role != ShareRole::Owner
                }
                ShareFilter::OrgWide => share.org_role != OrgShareRole::None,
            })
            .filter(|share| role.is_none_or(|expected| share.role == expected))
            .filter(|share| include_frozen || !share.frozen)
            .take(limit)
            .collect();

        let mut out = json!({
            "orgId": feed.org_id,
            "state": feed.state,
            "count": chats.len(),
            "chats": chats,
        });
        if let Some(error) = feed.error {
            out["error"] = json!(error);
        }
        Ok(out)
    }

    async fn resolve_accessible_share_for_notes(
        &self,
        key: &str,
    ) -> Result<(String, Option<ShareSummary>), String> {
        let origin = self.zeron.origin();
        if origin.side_chats_only {
            let own_id = origin
                .chat_id
                .as_deref()
                .ok_or_else(|| "shared sessions are outside a side-chat agent's scope".to_owned())?;
            if key == own_id {
                let share = match self.zeron.chat_share(own_id).await {
                    Ok(share) => share,
                    Err(RpcError::UnknownMethod(_)) => match self.zeron.shared_chats_feed().await {
                        Ok(feed) => feed.shares.into_iter().find(|s| s.chat_id == own_id),
                        Err(_) => None,
                    },
                    Err(err) => return Err(plain(err)),
                };
                return Ok((own_id.to_owned(), share));
            }
            if let Ok(feed) = self.zeron.shared_chats_feed().await
                && let Ok(Some(share)) = resolve_share_in(&feed.shares, key)
                && share.chat_id == own_id
            {
                return Ok((own_id.to_owned(), Some(share.clone())));
            }
            return Err("shared sessions outside your own chat are outside a side-chat agent's scope".into());
        }

        let matched = match self.zeron.shared_chats_feed().await {
            Ok(feed) => resolve_share_in(&feed.shares, key)?.cloned(),
            Err(RpcError::UnknownMethod(_)) => None,
            Err(err) => return Err(plain(err)),
        };
        if let Some(share) = matched {
            return Ok((share.chat_id.clone(), Some(share)));
        }

        match self.zeron.chat_share(key).await {
            Ok(Some(share)) => Ok((share.chat_id.clone(), Some(share))),
            Ok(None) => {
                if origin.chat_id.as_deref() == Some(key) {
                    Ok((key.to_owned(), None))
                } else {
                    Err(format!(
                        "chat {key:?} is not a shared session or is inaccessible (see list_shared_chats)"
                    ))
                }
            }
            Err(err) => Err(plain(err)),
        }
    }

    async fn read_team_notes(&self, args: ReadTeamNotesArgs) -> Result<Value, String> {
        let key = args.chat.trim();
        if key.is_empty() {
            return Err("chat is required".into());
        }
        let limit = args.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
        let (target_chat_id, share) = self.resolve_accessible_share_for_notes(key).await?;

        if self.zeron.origin().side_chats_only
            && self.zeron.origin().chat_id.as_deref() != Some(target_chat_id.as_str())
        {
            return Err("shared sessions outside your own chat are outside a side-chat agent's scope".into());
        }

        let feed = self
            .zeron
            .chat_comments_feed(&target_chat_id)
            .await
            .map_err(plain)?;
        let mut notes: Vec<SessionComment> = feed
            .comments
            .into_iter()
            .filter(|c| c.seq > args.after_seq)
            .filter(|c| args.include_deleted || c.deleted_at.is_none())
            .collect();
        notes.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        notes.truncate(limit);

        let mut out = json!({
            "chatId": target_chat_id,
            "role": share.as_ref().map(|s| s.role),
            "humanOnly": true,
            "readOnly": true,
            "state": feed.state,
            "count": notes.len(),
            "notes": notes,
        });
        if let Some(error) = feed.error {
            out["error"] = json!(error);
        }
        Ok(out)
    }

    async fn get_org_policies(&self) -> Result<Value, String> {
        let raw = self.zeron.org_policies().await.map_err(plain)?;
        let reply: OrgPoliciesReply = serde_json::from_value(raw)
            .map_err(|e| format!("GetOrgPolicies: unexpected shape: {e}"))?;
        Ok(json!({
            "orgId": reply.org_id,
            "state": reply.state,
            "policies": {
                "allowWholeOrgShare": reply.policies.allow_whole_org_share,
                "allowLocalHostDrivers": reply.policies.allow_local_host_drivers,
                "allowLocalVaultLeases": reply.policies.allow_local_vault_leases,
                "defaultLocalApprovalOwnerOnly": reply.policies.default_local_approval_owner_only,
                "orgCloudEnabled": reply.policies.org_cloud_enabled,
                "orgCloudMemberMonthlyCreditCap": reply.policies.org_cloud_member_monthly_credit_cap,
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::catalog;
    use crate::zeron::{Origin, Zeron};
    use async_trait::async_trait;
    use futures::StreamExt;
    use std::sync::{Arc, Mutex};
    use zeron_proto::{SessionHostKind, ShareMember};
    use zeron_rpc::{RpcReply, RpcService, memory_client, methods};

    struct FakeMultiplayerEngine {
        shares: Vec<ShareSummary>,
        extra_shares: std::collections::HashMap<String, ShareSummary>,
        comments_by_chat: std::collections::HashMap<String, Vec<SessionComment>>,
        policies_payload: Value,
        org_id: Option<String>,
        feed_state: SubscriptionState,
        comments_watched: Mutex<Vec<String>>,
    }

    impl Default for FakeMultiplayerEngine {
        fn default() -> Self {
            let s_owner = ShareSummary {
                chat_id: "chat-owner-1".into(),
                root_chat_id: "chat-owner-1".into(),
                org_id: "org-1".into(),
                owner_user_id: "u-me".into(),
                host_device_id: "dev-local".into(),
                host_kind: SessionHostKind::Local,
                space_id: Some("sp-1".into()),
                repo_id: None,
                github_repo: Some("acme/zeron".into()),
                branch: Some("main".into()),
                title: "My Owned Share".into(),
                org_role: OrgShareRole::None,
                local_terminal_opt_in: false,
                local_write_opt_in: false,
                owner_only_approvals: true,
                frozen: false,
                acl_version: 1,
                updated_at: 400,
                role: ShareRole::Owner,
                members: Vec::new(),
            };
            let s_direct_driver = ShareSummary {
                chat_id: "chat-driver-2".into(),
                root_chat_id: "chat-driver-2".into(),
                org_id: "org-1".into(),
                owner_user_id: "u-alice".into(),
                host_device_id: "org-cloud-1".into(),
                host_kind: SessionHostKind::OrgCloud,
                space_id: None,
                repo_id: None,
                github_repo: Some("acme/api".into()),
                branch: Some("feat/auth".into()),
                title: "Auth Pairing".into(),
                org_role: OrgShareRole::None,
                local_terminal_opt_in: false,
                local_write_opt_in: false,
                owner_only_approvals: true,
                frozen: false,
                acl_version: 2,
                updated_at: 300,
                role: ShareRole::Driver,
                members: vec![ShareMember {
                    user_id: "u-me".into(),
                    role: ShareRole::Driver,
                    invited_by: "u-alice".into(),
                    created_at: 100,
                }],
            };
            let s_org_viewer = ShareSummary {
                chat_id: "chat-org-3".into(),
                root_chat_id: "chat-org-3".into(),
                org_id: "org-1".into(),
                owner_user_id: "u-bob".into(),
                host_device_id: "dev-bob".into(),
                host_kind: SessionHostKind::Local,
                space_id: None,
                repo_id: None,
                github_repo: None,
                branch: None,
                title: "Org Incident Review".into(),
                org_role: OrgShareRole::Viewer,
                local_terminal_opt_in: false,
                local_write_opt_in: false,
                owner_only_approvals: true,
                frozen: false,
                acl_version: 3,
                updated_at: 200,
                role: ShareRole::Viewer,
                members: Vec::new(),
            };
            let s_frozen_org_driver = ShareSummary {
                chat_id: "chat-frozen-4".into(),
                root_chat_id: "chat-frozen-4".into(),
                org_id: "org-1".into(),
                owner_user_id: "u-carol".into(),
                host_device_id: "org-cloud-2".into(),
                host_kind: SessionHostKind::OrgCloud,
                space_id: None,
                repo_id: None,
                github_repo: None,
                branch: None,
                title: "Frozen Org Session".into(),
                org_role: OrgShareRole::Driver,
                local_terminal_opt_in: false,
                local_write_opt_in: false,
                owner_only_approvals: true,
                frozen: true,
                acl_version: 4,
                updated_at: 100,
                role: ShareRole::Driver,
                members: Vec::new(),
            };

            let mut comments_by_chat = std::collections::HashMap::new();
            comments_by_chat.insert(
                "chat-driver-2".into(),
                vec![
                    SessionComment {
                        seq: 1,
                        rev_seq: None,
                        id: "c-1".into(),
                        chat_id: "chat-driver-2".into(),
                        author_user_id: "u-alice".into(),
                        body: "Initial note".into(),
                        reply_to_message_id: None,
                        mentions: Vec::new(),
                        created_at: 1000,
                        edited_at: None,
                        deleted_at: None,
                    },
                    SessionComment {
                        seq: 2,
                        rev_seq: Some(3),
                        id: "c-2".into(),
                        chat_id: "chat-driver-2".into(),
                        author_user_id: "u-bob".into(),
                        body: "Removed note".into(),
                        reply_to_message_id: None,
                        mentions: Vec::new(),
                        created_at: 1100,
                        edited_at: None,
                        deleted_at: Some(1200),
                    },
                    SessionComment {
                        seq: 3,
                        rev_seq: Some(4),
                        id: "c-3".into(),
                        chat_id: "chat-driver-2".into(),
                        author_user_id: "u-alice".into(),
                        body: "Follow-up note".into(),
                        reply_to_message_id: Some("msg-9".into()),
                        mentions: vec!["u-me".into()],
                        created_at: 1300,
                        edited_at: Some(1350),
                        deleted_at: None,
                    },
                ],
            );

            Self {
                shares: vec![s_owner, s_direct_driver, s_org_viewer, s_frozen_org_driver],
                extra_shares: std::collections::HashMap::new(),
                comments_by_chat,
                policies_payload: json!({
                    "orgId": "org-1",
                    "state": "ready",
                    "policies": {
                        "allowWholeOrgShare": true,
                        "allowLocalHostDrivers": false,
                        "allowLocalVaultLeases": false,
                        "defaultLocalApprovalOwnerOnly": true,
                        "orgCloudEnabled": true,
                        "orgCloudMemberMonthlyCreditCap": 5000,
                        "secretSigningKey": "should-never-leak"
                    }
                }),
                org_id: Some("org-1".into()),
                feed_state: SubscriptionState::Ready,
                comments_watched: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl RpcService for FakeMultiplayerEngine {
        async fn handle(&self, method: &str, params: Value) -> Result<RpcReply, RpcError> {
            match method {
                methods::WATCH_SHARED_CHATS => {
                    let payload = json!({
                        "state": self.feed_state,
                        "orgId": self.org_id,
                        "shares": self.shares,
                    });
                    Ok(RpcReply::Stream(
                        futures::stream::iter([payload]).chain(futures::stream::pending()).boxed(),
                    ))
                }
                methods::GET_CHAT_SHARE => {
                    let chat_id = params["chatId"].as_str().unwrap_or_default();
                    let found = self
                        .shares
                        .iter()
                        .find(|s| s.chat_id == chat_id)
                        .cloned()
                        .or_else(|| self.extra_shares.get(chat_id).cloned());
                    RpcReply::value(&json!({ "share": found }))
                }
                methods::WATCH_CHAT_COMMENTS => {
                    let chat_id = params["chatId"].as_str().unwrap_or_default().to_owned();
                    self.comments_watched.lock().unwrap().push(chat_id.clone());
                    let comments = self
                        .comments_by_chat
                        .get(&chat_id)
                        .cloned()
                        .unwrap_or_default();
                    let payload = json!({
                        "state": SubscriptionState::Ready,
                        "chatId": chat_id,
                        "comments": comments,
                    });
                    Ok(RpcReply::Stream(
                        futures::stream::iter([payload]).chain(futures::stream::pending()).boxed(),
                    ))
                }
                methods::GET_ORG_POLICIES => RpcReply::value(&self.policies_payload),
                other => Err(RpcError::UnknownMethod(other.into())),
            }
        }
    }

    fn tools_with(engine: Arc<FakeMultiplayerEngine>, origin: Origin) -> Tools {
        Tools::new(Arc::new(Zeron::with_client(memory_client(engine), origin)))
    }

    #[test]
    fn catalog_contains_only_read_only_multiplayer_tools_and_zero_mutations() {
        let defs = catalog();
        let names: Vec<&str> = defs.iter().map(|d| d.name).collect();
        for required in NAMES {
            assert!(names.contains(&required), "missing {required}");
        }
        let forbidden_fragments = [
            "post_comment",
            "edit_comment",
            "delete_comment",
            "post_note",
            "edit_note",
            "delete_note",
            "write_note",
            "update_share",
            "delete_share",
            "add_share_member",
            "remove_share_member",
            "chat_share",
            "set_presence",
            "chat_presence",
            "fork_chat",
            "set_org_polic",
            "update_org_polic",
        ];
        for name in &names {
            for frag in forbidden_fragments {
                assert!(
                    !name.contains(frag),
                    "unexpected mutation/write multiplayer tool {name:?} in catalog"
                );
            }
        }
    }

    #[tokio::test]
    async fn list_shared_chats_filters_by_audience_role_frozen_and_limit() {
        let engine = Arc::new(FakeMultiplayerEngine::default());
        let tools = tools_with(engine, Origin::default());

        let all = tools.call(LIST_SHARED_CHATS, json!({})).await.unwrap();
        assert_eq!(all["orgId"], "org-1");
        assert_eq!(all["state"], "ready");
        assert_eq!(all["count"], 4);

        let shared_with_me = tools
            .call(LIST_SHARED_CHATS, json!({ "filter": "shared_with_me" }))
            .await
            .unwrap();
        assert_eq!(shared_with_me["count"], 1);
        assert_eq!(shared_with_me["chats"][0]["chatId"], "chat-driver-2");
        assert_eq!(shared_with_me["chats"][0]["role"], "driver");
        assert_eq!(shared_with_me["chats"][0]["hostKind"], "org_cloud");

        let org_wide = tools
            .call(LIST_SHARED_CHATS, json!({ "filter": "org_wide" }))
            .await
            .unwrap();
        assert_eq!(org_wide["count"], 2);

        let org_wide_active = tools
            .call(
                LIST_SHARED_CHATS,
                json!({ "filter": "org_wide", "include_frozen": false }),
            )
            .await
            .unwrap();
        assert_eq!(org_wide_active["count"], 1);
        assert_eq!(org_wide_active["chats"][0]["chatId"], "chat-org-3");

        let drivers = tools
            .call(
                LIST_SHARED_CHATS,
                json!({ "role": "driver", "include_frozen": true, "limit": 1 }),
            )
            .await
            .unwrap();
        assert_eq!(drivers["count"], 1);
        assert_eq!(drivers["chats"][0]["chatId"], "chat-driver-2");

        assert!(
            tools
                .call(LIST_SHARED_CHATS, json!({ "filter": "private" }))
                .await
                .is_err()
        );
        assert!(
            tools
                .call(LIST_SHARED_CHATS, json!({ "role": "admin" }))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn read_team_notes_resolves_filters_enforces_human_only_and_rejects_unshared() {
        let mut engine = FakeMultiplayerEngine::default();
        engine.extra_shares.insert(
            "chat-extra-9".into(),
            ShareSummary {
                chat_id: "chat-extra-9".into(),
                root_chat_id: "chat-extra-9".into(),
                org_id: "org-1".into(),
                owner_user_id: "u-dan".into(),
                host_device_id: "dev-dan".into(),
                host_kind: SessionHostKind::Local,
                space_id: None,
                repo_id: None,
                github_repo: None,
                branch: None,
                title: "Extra Share".into(),
                org_role: OrgShareRole::None,
                local_terminal_opt_in: false,
                local_write_opt_in: false,
                owner_only_approvals: true,
                frozen: false,
                acl_version: 1,
                updated_at: 50,
                role: ShareRole::Viewer,
                members: Vec::new(),
            },
        );
        engine.comments_by_chat.insert(
            "chat-extra-9".into(),
            vec![SessionComment {
                seq: 1,
                rev_seq: None,
                id: "c-extra".into(),
                chat_id: "chat-extra-9".into(),
                author_user_id: "u-dan".into(),
                body: "via get_chat_share".into(),
                reply_to_message_id: None,
                mentions: Vec::new(),
                created_at: 500,
                edited_at: None,
                deleted_at: None,
            }],
        );
        let engine = Arc::new(engine);
        let tools = tools_with(
            engine.clone(),
            Origin {
                chat_id: Some("chat-own-unshared".into()),
                ..Default::default()
            },
        );

        // By prefix
        let res = tools
            .call(READ_TEAM_NOTES, json!({ "chat": "chat-driver" }))
            .await
            .unwrap();
        assert_eq!(res["chatId"], "chat-driver-2");
        assert_eq!(res["role"], "driver");
        assert_eq!(res["humanOnly"], true);
        assert_eq!(res["readOnly"], true);
        assert_eq!(res["state"], "ready");
        assert_eq!(res["count"], 2);
        assert_eq!(res["notes"][0]["id"], "c-1");
        assert_eq!(res["notes"][1]["id"], "c-3");

        // By exact title (case-insensitive) + after_seq + include_deleted
        let with_deleted = tools
            .call(
                READ_TEAM_NOTES,
                json!({ "chat": "auth pairing", "after_seq": 1, "include_deleted": true, "limit": 1 }),
            )
            .await
            .unwrap();
        assert_eq!(with_deleted["count"], 1);
        assert_eq!(with_deleted["notes"][0]["id"], "c-2");
        assert_eq!(with_deleted["notes"][0]["deletedAt"], 1200);

        // Fallback via GET_CHAT_SHARE
        let extra = tools
            .call(READ_TEAM_NOTES, json!({ "chat": "chat-extra-9" }))
            .await
            .unwrap();
        assert_eq!(extra["role"], "viewer");
        assert_eq!(extra["notes"][0]["body"], "via get_chat_share");

        // Graceful own chat fallback when unshared
        let own = tools
            .call(READ_TEAM_NOTES, json!({ "chat": "chat-own-unshared" }))
            .await
            .unwrap();
        assert_eq!(own["chatId"], "chat-own-unshared");
        assert_eq!(own["count"], 0);
        assert_eq!(own["humanOnly"], true);
        assert_eq!(own["readOnly"], true);

        // Arbitrary unknown/unshared chat rejected BEFORE WatchChatComments
        let err = tools
            .call(READ_TEAM_NOTES, json!({ "chat": "someone-elses-private-chat" }))
            .await
            .unwrap_err();
        assert!(err.contains("not a shared session"), "{err}");
        assert!(
            !engine
                .comments_watched
                .lock()
                .unwrap()
                .iter()
                .any(|c| c == "someone-elses-private-chat")
        );
    }

    #[tokio::test]
    async fn side_chats_only_refuses_list_shared_chats_and_other_chat_notes() {
        let engine = Arc::new(FakeMultiplayerEngine::default());
        let side_tools = tools_with(
            engine.clone(),
            Origin {
                chat_id: Some("chat-owner-1".into()),
                side_chats_only: true,
                ..Default::default()
            },
        );

        let err = side_tools
            .call(LIST_SHARED_CHATS, json!({}))
            .await
            .unwrap_err();
        assert!(err.contains("side-chat"), "{err}");

        let err_other = side_tools
            .call(READ_TEAM_NOTES, json!({ "chat": "chat-driver-2" }))
            .await
            .unwrap_err();
        assert!(err_other.contains("side-chat"), "{err_other}");
        assert!(
            !engine
                .comments_watched
                .lock()
                .unwrap()
                .iter()
                .any(|c| c == "chat-driver-2")
        );

        let own = side_tools
            .call(READ_TEAM_NOTES, json!({ "chat": "chat-owner-1" }))
            .await
            .unwrap();
        assert_eq!(own["chatId"], "chat-owner-1");
        assert_eq!(own["role"], "owner");
        assert_eq!(own["humanOnly"], true);
        assert_eq!(own["readOnly"], true);
    }

    #[tokio::test]
    async fn get_org_policies_returns_expected_fields_without_secrets() {
        let engine = Arc::new(FakeMultiplayerEngine::default());
        let tools = tools_with(engine, Origin::default());
        let res = tools.call(GET_ORG_POLICIES, json!({})).await.unwrap();
        assert_eq!(res["orgId"], "org-1");
        assert_eq!(res["state"], "ready");
        assert_eq!(
            res["policies"],
            json!({
                "allowWholeOrgShare": true,
                "allowLocalHostDrivers": false,
                "allowLocalVaultLeases": false,
                "defaultLocalApprovalOwnerOnly": true,
                "orgCloudEnabled": true,
                "orgCloudMemberMonthlyCreditCap": 5000,
            })
        );
        assert!(res["policies"].get("secretSigningKey").is_none());
    }
}
