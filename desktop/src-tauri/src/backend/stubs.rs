//! Per-command stub table for secondary RPCs.
//!
//! Each command returns the *shape its callers expect* (list, map, set or
//! nil) instead of a blanket `{}`. Commands not listed here fall back to
//! `[]` for `get-*` names and `nil` otherwise. Every hit is logged.

use super::transit::Tv;

fn empty_list() -> Tv {
    Tv::Arr(vec![])
}

/// Returns `Some(response)` when the command has a known empty response.
pub fn stub(command: &str) -> Option<Tv> {
    let value = match command {
        // collections returned as vectors
        "get-unread-comment-threads"
        | "get-profiles-for-file-comments"
        | "get-comment-threads"
        | "get-file-comments"
        | "get-file-libraries"
        | "get-file-object-thumbnails"
        | "get-file-referenced-by"
        | "get-library-file-references"
        | "get-team-invitations"
        | "get-team-members"
        | "get-team-deleted-files"
        | "get-team-deleted-projects"
        | "get-deleted-projects"
        | "get-team-webhooks"
        | "get-team-font-variants"
        | "get-webhooks"
        | "get-access-tokens"
        | "get-integrations"
        | "get-file-snapshots"
        | "get-file-share-links"
        | "get-share-links"
        | "get-plugins"
        | "get-project-snapshots"
        | "get-fonts"
        | "get-font-variants" => empty_list(),

        // maps
        "get-subscription-usage" | "get-team-usage" | "get-project-stats" => Tv::Map(vec![]),
        "has-file-libraries" => Tv::Bool(false),
        "get-enabled-flags" => Tv::set_of(vec![]),
        "get-comment-thread" | "get-file-snapshot" | "get-share-link" | "prepare-register-profile" => Tv::Null,

        // mutations / fire-and-forget
        "push-audit-events"
        | "update-file-thumbnail"
        | "create-file-thumbnail"
        | "delete-file-thumbnail"
        | "set-file-shared"
        | "update-project-pin"
        | "update-profile-photo"
        | "delete-profile-photo"
        | "update-profile-notifications"
        | "update-profile-password"
        | "create-file-snapshot"
        | "update-file-snapshot"
        | "delete-file-snapshot"
        | "restore-file-snapshot"
        | "update-comment-thread-status"
        | "update-comment-thread"
        | "mark-all-threads-as-read"
        | "create-comment-thread"
        | "delete-comment-thread"
        | "update-comment"
        | "create-comment"
        | "delete-comment"
        | "create-webhook"
        | "update-webhook"
        | "delete-webhook"
        | "update-team"
        | "update-team-photo"
        | "delete-team-photo"
        | "update-team-invitation"
        | "delete-team-invitation"
        | "create-team-invitation"
        | "update-default-team"
        | "leave-team"
        | "delete-team"
        | "link-file-to-library"
        | "unlink-file-from-library"
        | "ignore-file-library-sync-status"
        | "update-file-library-sync-status" => Tv::Null,
        _ => return None,
    };
    Some(value)
}

/// Default response for commands absent from the stub table.
pub fn default_stub(command: &str) -> Tv {
    if command.starts_with("get-") || command.starts_with("has-") {
        empty_list()
    } else {
        Tv::Null
    }
}
