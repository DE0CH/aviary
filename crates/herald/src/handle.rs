//! Channel handles: `<chat id>.<signature>`, the signature an HMAC-SHA256 of the ownership scope and the chat id under
//! `HERALD_HANDLE_KEY`, cut to 128 bits and written in unpadded base64url. A handle is valid only for a caller whose
//! verified gateway identity (`Aviary-Sandbox-Conversation` and optional `Aviary-Sandbox-Project`) matches its scope.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::hmac;
use subtle::ConstantTimeEq as _;

/// Bytes of the MAC kept in a handle.
const SIG_BYTES: usize = 16;

/// Ownership scope of a channel handle: bound either to a single conversation (standalone chat or legacy handle) or
/// shared across every conversation belonging to one project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope<'a> {
    Conversation(&'a str),
    Project(&'a str),
}

/// Verified caller identity extracted from gateway headers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caller<'a> {
    pub conversation: &'a str,
    pub project: Option<&'a str>,
}

impl<'a> Caller<'a> {
    /// Ownership scope for a newly created channel: shared across the project when inside one, otherwise bound to
    /// this conversation alone.
    #[must_use]
    pub const fn create_scope(self) -> Scope<'a> {
        match self.project {
            Some(project) => Scope::Project(project),
            None => Scope::Conversation(self.conversation),
        }
    }

    fn authorized_scopes(self) -> impl Iterator<Item = Scope<'a>> {
        self.project
            .into_iter()
            .map(Scope::Project)
            .chain(std::iter::once(Scope::Conversation(self.conversation)))
    }
}

/// The signing key.
#[derive(Clone)]
pub struct Key(hmac::Key);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

impl Key {
    /// A key from the configured secret (at least 32 bytes of text).
    #[must_use]
    pub fn new(secret: &str) -> Self {
        Self(hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()))
    }

    fn mac(&self, scope: Scope<'_>, chat_id: i64) -> hmac::Tag {
        let msg = match scope {
            Scope::Conversation(conversation) => format!("herald-channel-v1\n{conversation}\n{chat_id}"),
            Scope::Project(project) => format!("herald-channel-project-v1\n{project}\n{chat_id}"),
        };
        hmac::sign(&self.0, msg.as_bytes())
    }

    /// The handle of `chat_id` for `scope`.
    #[must_use]
    pub fn sign(&self, scope: Scope<'_>, chat_id: i64) -> String {
        let tag = self.mac(scope, chat_id);
        format!("{chat_id}.{}", URL_SAFE_NO_PAD.encode(&tag.as_ref()[..SIG_BYTES]))
    }

    /// The chat id of `handle` when `caller` is authorised for its scope.
    #[must_use]
    pub fn verify(&self, caller: Caller<'_>, handle: &str) -> Option<i64> {
        let (id, sig) = handle.split_once('.')?;
        let chat_id: i64 = id.parse().ok()?;
        let sig = URL_SAFE_NO_PAD.decode(sig).ok()?;
        if sig.len() != SIG_BYTES {
            return None;
        }
        caller
            .authorized_scopes()
            .any(|scope| bool::from(self.mac(scope, chat_id).as_ref()[..SIG_BYTES].ct_eq(&sig)))
            .then_some(chat_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standalone(conversation: &str) -> Caller<'_> {
        Caller {
            conversation,
            project: None,
        }
    }

    fn in_project<'a>(conversation: &'a str, project: &'a str) -> Caller<'a> {
        Caller {
            conversation,
            project: Some(project),
        }
    }

    #[test]
    fn a_handle_works_only_for_its_conversation() {
        let k = Key::new("0123456789abcdef0123456789abcdef");
        let h = k.sign(standalone("conv-a").create_scope(), -1_001_234_567_890);
        assert_eq!(k.verify(standalone("conv-a"), &h), Some(-1_001_234_567_890));
        assert_eq!(k.verify(standalone("conv-b"), &h), None);
        assert_eq!(k.verify(in_project("conv-b", "proj-1"), &h), None);
        // legacy conversation handle still works for its creator even if a project header is present
        assert_eq!(k.verify(in_project("conv-a", "proj-1"), &h), Some(-1_001_234_567_890));
        assert_eq!(
            k.verify(standalone("conv-a"), "-1001234567891.AAAAAAAAAAAAAAAAAAAAAA"),
            None
        );
        let other = Key::new("another key, also long enough to use");
        assert_eq!(other.verify(standalone("conv-a"), &h), None);
    }

    #[test]
    fn a_project_handle_is_shared_only_within_its_project() {
        let k = Key::new("0123456789abcdef0123456789abcdef");
        let creator = in_project("conv-1", "proj-a");
        assert_eq!(creator.create_scope(), Scope::Project("proj-a"));
        let h = k.sign(creator.create_scope(), -1_001_234_567_890);
        // creator and sibling conversations in the same project succeed
        assert_eq!(k.verify(creator, &h), Some(-1_001_234_567_890));
        assert_eq!(k.verify(in_project("conv-2", "proj-a"), &h), Some(-1_001_234_567_890));
        // another project (e.g. a copied snapshot with a new project id) is refused
        assert_eq!(k.verify(in_project("conv-3", "proj-b"), &h), None);
        // standalone conversation is refused, even if its id happens to equal the project id (domain separation)
        assert_eq!(k.verify(standalone("conv-1"), &h), None);
        assert_eq!(k.verify(standalone("proj-a"), &h), None);
    }

    #[test]
    fn a_tampered_handle_is_refused() {
        let k = Key::new("0123456789abcdef0123456789abcdef");
        let h = k.sign(Scope::Conversation("c"), -10_042);
        let (id, sig) = h.split_once('.').unwrap();
        assert_eq!(
            k.verify(standalone("c"), &format!("{}.{sig}", id.replace("042", "043"))),
            None
        );
        assert_eq!(k.verify(standalone("c"), &format!("{id}.{}", &sig[1..])), None);
        assert_eq!(k.verify(standalone("c"), id), None);
        assert_eq!(k.verify(standalone("c"), ""), None);
    }
}
