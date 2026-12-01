//! Bounded HTTPS transport of a result already authorized by a descriptor.
use super::{ArtifactError, check, invalid};
use crate::{
    acquire::https::{
        DownloadRequest, HttpsError, HttpsTransportPolicy, MAX_HTTPS_DEADLINE_SECONDS,
        download_into,
    },
    cancellation::{Cancellation, cancellation_io, is_cancellation_io},
    result::{
        AdmittedResult, MAX_RESULT_ARTIFACT_BYTES, ResultError, ResultManifest, admit_result,
    },
    store::{ContentDigest, RootName, Store, StoreError},
};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeSet,
    io::{self, Read as _, Seek as _, Write as _},
    time::{Duration, Instant},
};

pub(super) struct Cache {
    origin: String,
    #[cfg(test)]
    pub(super) test_certificate: Option<rustls::pki_types::CertificateDer<'static>>,
}

impl Cache {
    pub(super) fn new(origin: &str) -> Self {
        Self {
            origin: origin.to_owned(),
            #[cfg(test)]
            test_certificate: None,
        }
    }

    fn download(
        &self,
        resource: &str,
        digest: ContentDigest,
        maximum_bytes: u64,
        start: Instant,
        cancellation: &Cancellation,
        append: impl FnMut(&[u8]) -> Result<(), HttpsError>,
    ) -> Result<(), ArtifactError> {
        let url = format!("{}/{resource}/sha256/{digest}", self.origin);
        download_into(
            DownloadRequest {
                url: &url,
                maximum_bytes,
                policy: HttpsTransportPolicy {
                    deadline: Duration::from_secs(MAX_HTTPS_DEADLINE_SECONDS),
                    maximum_redirects: 0,
                },
                #[cfg(test)]
                test_certificate: self.test_certificate.clone(),
                #[cfg(not(test))]
                test_certificate: None,
                accept: None,
                hosts: None,
                redirect_origins: Some(&[]),
            },
            start,
            cancellation,
            append,
        )
        .map_err(|error| transfer_error(digest, error))
    }

    pub(super) fn import(
        &self,
        store: &Store,
        root: &RootName,
        pin: ContentDigest,
        manifest: &ResultManifest,
        start: Instant,
        cancellation: &Cancellation,
    ) -> Result<AdmittedResult, ArtifactError> {
        check(cancellation)?;
        if manifest.is_system() {
            return Err(invalid(
                "HTTPS cache only supports ordinary package results",
            ));
        }
        let expected = manifest.encode()?;
        let mut received = Vec::new();
        self.download(
            "results",
            pin,
            expected.len() as u64,
            start,
            cancellation,
            |chunk| {
                received.extend_from_slice(chunk);
                Ok(())
            },
        )?;
        if received != expected || ContentDigest::sha256(&received) != pin {
            return Err(remote(
                pin,
                "result manifest disagrees with the signed descriptor",
            ));
        }

        let digests = manifest
            .outputs()
            .values()
            .map(|output| output.artifact)
            .collect::<BTreeSet<_>>();
        let mut remaining = MAX_RESULT_ARTIFACT_BYTES;
        let (missing, _interest) = {
            let operation = store.operation()?;
            let mut cached = Vec::new();
            let mut missing = Vec::new();
            for digest in digests {
                let object = operation
                    .verify_checked(digest, crate::build::MAX_OUTPUT_BYTES, || {
                        io_check(cancellation)
                    })
                    .map_err(store_error)?;
                if let Some(object) = object {
                    remaining = remaining
                        .checked_sub(object.size())
                        .ok_or_else(|| {
                            invalid("verified local objects exceed the package result budget")
                        })?;
                    cached.push(digest);
                } else {
                    missing.push(digest);
                }
            }
            let interest = if cached.is_empty() {
                None
            } else {
                Some(operation.retain_objects(&cached, &[])?)
            };
            (missing, interest)
        };

        if missing.is_empty() {
            return admit(store, root, manifest, pin, cancellation);
        }

        // One unlinked file holds the newly fetched closure. No Store barrier
        // is held over network I/O; the live interest covers only reused objects.
        let mut spool = tempfile::tempfile()?;
        let mut staged = Vec::with_capacity(missing.len());
        for digest in missing {
            let maximum = remaining.min(crate::build::MAX_OUTPUT_BYTES);
            let mut size = 0;
            let mut hasher = Sha256::new();
            self.download(
                "objects",
                digest,
                maximum,
                start,
                cancellation,
                |chunk| {
                    spool.write_all(chunk).map_err(StoreError::Io)?;
                    hasher.update(chunk);
                    size += chunk.len() as u64;
                    Ok(())
                },
            )?;
            if ContentDigest::from_sha256_hash(hasher.finalize().into()) != digest {
                return Err(remote(
                    digest,
                    "object does not match its manifest digest",
                ));
            }
            remaining -= size;
            staged.push((digest, size));
        }

        check(cancellation)?;
        spool.rewind()?;
        let operation = store.operation()?;
        for (digest, size) in staged {
            // Rehash before CAS publication. The Store barrier excludes GC
            // until complete result admission hands off its own retention.
            let reader = (&mut spool).take(size);
            operation
                .ingest(
                    CheckedRead {
                        reader,
                        cancellation,
                    },
                    digest,
                    size,
                )
                .map_err(store_error)?;
        }
        admit(store, root, manifest, pin, cancellation)
    }
}

fn admit(
    store: &Store,
    root: &RootName,
    manifest: &ResultManifest,
    pin: ContentDigest,
    cancellation: &Cancellation,
) -> Result<AdmittedResult, ArtifactError> {
    match admit_result(store, root, manifest, pin, cancellation) {
        Err(ResultError::Cancelled) => Err(ArtifactError::Cancelled),
        result => Ok(result?),
    }
}

struct CheckedRead<'a, R> {
    reader: R,
    cancellation: &'a Cancellation,
}

impl<R: io::Read> io::Read for CheckedRead<'_, R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        io_check(self.cancellation)?;
        self.reader.read(bytes)
    }
}

fn io_check(cancellation: &Cancellation) -> io::Result<()> {
    cancellation
        .check()
        .map_err(|_| cancellation_io())
}

fn store_error(error: StoreError) -> ArtifactError {
    match error {
        StoreError::Io(ref source) if is_cancellation_io(source) => ArtifactError::Cancelled,
        other => ArtifactError::Store(other),
    }
}

fn transfer_error(digest: ContentDigest, error: HttpsError) -> ArtifactError {
    match error {
        HttpsError::Cancelled => ArtifactError::Cancelled,
        HttpsError::Store(StoreError::Io(error)) => ArtifactError::Io(error),
        error => remote(digest, error.to_string()),
    }
}

fn remote(digest: ContentDigest, reason: impl Into<String>) -> ArtifactError {
    ArtifactError::Remote {
        digest,
        reason: reason.into(),
    }
}
