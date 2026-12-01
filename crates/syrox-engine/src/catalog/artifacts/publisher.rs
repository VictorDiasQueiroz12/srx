use super::{ArtifactError, read_file};
use crate::{config::ArtifactPublisher, store::ContentDigest};
use ring::signature::{ED25519, UnparsedPublicKey};
use syrox_encoding::formats::ARTIFACT_PUBLISHER_SIGNATURE_LINE;

const HEADER: &[u8] = ARTIFACT_PUBLISHER_SIGNATURE_LINE.as_bytes();
const DIGEST_BYTES: usize = 32;
const SIGNATURE_BYTES: usize = 64;
const ENVELOPE_BYTES: usize = HEADER.len() + DIGEST_BYTES + SIGNATURE_BYTES;

pub(super) fn verify_local(
    publisher: &ArtifactPublisher,
    descriptor: ContentDigest,
) -> Result<(), ArtifactError> {
    let signature = match read_file(&publisher.signature, ENVELOPE_BYTES as u64) {
        Err(ArtifactError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ArtifactError::Untrusted(
                "signature file is missing",
            ));
        }
        Err(ArtifactError::Invalid(_)) => {
            return Err(ArtifactError::Untrusted("invalid signature file"));
        }
        result => result?,
    };
    verify(publisher, descriptor, &signature)
}

fn verify(
    publisher: &ArtifactPublisher,
    descriptor: ContentDigest,
    signature: &[u8],
) -> Result<(), ArtifactError> {
    let (key_id, signature) = signature
        .strip_prefix(HEADER)
        .and_then(|body| body.split_first_chunk::<DIGEST_BYTES>())
        .filter(|(_, signature)| signature.len() == SIGNATURE_BYTES)
        .ok_or(ArtifactError::Untrusted(
            "invalid signature framing",
        ))?;

    let key_id = ContentDigest::from_sha256_hash(*key_id);
    if publisher.revoked.contains(&key_id) {
        return Err(ArtifactError::Untrusted("signing key is revoked"));
    }
    let key = publisher
        .trusted
        .get(&key_id)
        .ok_or(ArtifactError::Untrusted(
            "signing key is not in the allowlist",
        ))?;
    let mut message = [0; HEADER.len() + DIGEST_BYTES];
    message[..HEADER.len()].copy_from_slice(HEADER);
    message[HEADER.len()..].copy_from_slice(descriptor.as_bytes());
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&message, signature)
        .map_err(|_| ArtifactError::Untrusted("signature does not authenticate the descriptor"))
}
