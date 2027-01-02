//! Downloading a published toolchain from its OCI registry (`docs/toolchains.md`,
//! "Published format").
//!
//! A version is an image index, which lists one manifest per host platform, which
//! names one layer: the toolchain's `.tar.zst`. Each is named by the digest of its
//! contents, and every one is checked, so trusting the index's digest means trusting
//! the tarball.

use std::env;
use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use sha2::{Digest as _, Sha256};

/// Where toolchains are published.
const HOST: &str = "https://ghcr.io";
const REPOSITORY: &str = "yet-another-make/toolchains";

const INDEX_TYPE: &str = "application/vnd.oci.image.index.v1+json";
const MANIFEST_TYPE: &str = "application/vnd.oci.image.manifest.v1+json";
const ARTIFACT_TYPE: &str = "application/vnd.yam.toolchain.v1";
const LAYER_TYPE: &str = "application/vnd.oci.image.layer.v1.tar+zstd";

/// An index or manifest is a few KB; anything much larger isn't one.
const MAX_DOCUMENT: u64 = 1 << 20;

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("couldn't reach {host}: {source}")]
    Request {
        host: String,
        #[source]
        source: Box<ureq::Error>,
    },
    #[error("toolchain `{0}` isn't published")]
    NotPublished(String),
    #[error("{host} answered with HTTP status {status}")]
    Status { host: String, status: u16 },
    #[error("toolchain `{name}` isn't published for {platform}")]
    NoBuild { name: String, platform: String },
    #[error("the download doesn't match its digest: expected {expected}, got {actual}")]
    Digest { expected: String, actual: String },
    #[error("the registry's answer isn't a toolchain this version of yam can read: {0}")]
    Format(String),
    #[error("the download failed: {0}")]
    Download(#[source] io::Error),
}

/// A toolchain's tarball for this host, found in the registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tarball {
    /// The digest of the version's image index.
    pub index: String,
    pub digest: String,
    pub size: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    artifact_type: Option<String>,
    #[serde(default)]
    manifests: Vec<Descriptor>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    artifact_type: Option<String>,
    #[serde(default)]
    layers: Vec<Descriptor>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Descriptor {
    media_type: String,
    digest: String,
    size: u64,
    platform: Option<Platform>,
}

#[derive(Deserialize)]
struct Platform {
    os: String,
    architecture: String,
}

/// A connection to the toolchains' repository.
pub struct Registry {
    agent: ureq::Agent,
    host: String,
    /// A token for anonymous reads, which GHCR wants even for public packages.
    token: Option<String>,
}

impl Registry {
    /// The registry toolchains are published in.
    pub fn connect() -> Result<Self, RegistryError> {
        #[derive(Deserialize)]
        struct Token {
            token: String,
        }
        let mut registry = Self::at(HOST);
        let url = format!("{HOST}/token?service=ghcr.io&scope=repository:{REPOSITORY}:pull");
        let mut response = registry.get(&url, None)?;
        let text = read_document(response.body_mut())?;
        registry.token = Some(parse::<Token>(&text)?.token);
        Ok(registry)
    }

    fn at(host: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .user_agent(concat!("yam/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self {
            agent,
            host: host.to_string(),
            token: None,
        }
    }

    /// Find toolchain `name`'s tarball for this host. `digest` is what its image index
    /// must be, when that's known.
    pub fn find(&self, name: &str, digest: Option<&str>) -> Result<Tarball, RegistryError> {
        let (os, arch) = platform();
        self.find_for(name, digest, os, arch)
    }

    fn find_for(
        &self,
        name: &str,
        digest: Option<&str>,
        os: &str,
        arch: &str,
    ) -> Result<Tarball, RegistryError> {
        let bytes = self.document(digest.unwrap_or(name), INDEX_TYPE, name)?;
        let actual = digest_of(&bytes);
        if let Some(expected) = digest {
            check(expected, &actual)?;
        }
        let index: Index = parse(&bytes)?;
        check_type(index.artifact_type.as_deref())?;
        let entry = index
            .manifests
            .iter()
            .find(|m| {
                m.platform
                    .as_ref()
                    .is_some_and(|p| p.os == os && p.architecture == arch)
            })
            .ok_or_else(|| RegistryError::NoBuild {
                name: name.to_string(),
                platform: format!("{os}/{arch}"),
            })?;

        let bytes = self.document(&entry.digest, MANIFEST_TYPE, name)?;
        check(&entry.digest, &digest_of(&bytes))?;
        let manifest: Manifest = parse(&bytes)?;
        check_type(manifest.artifact_type.as_deref())?;
        match &manifest.layers[..] {
            [layer] if layer.media_type == LAYER_TYPE => Ok(Tarball {
                index: actual,
                digest: layer.digest.clone(),
                size: layer.size,
            }),
            [layer] => Err(RegistryError::Format(format!(
                "its layer is `{}`",
                layer.media_type
            ))),
            layers => Err(RegistryError::Format(format!(
                "it has {} layers",
                layers.len()
            ))),
        }
    }

    /// Download `tarball` into `to`, calling `progress` with the bytes so far. Fails
    /// unless what arrived has the tarball's digest.
    pub fn download(
        &self,
        tarball: &Tarball,
        to: &mut impl Write,
        mut progress: impl FnMut(u64),
    ) -> Result<(), RegistryError> {
        let url = format!("{}/v2/{REPOSITORY}/blobs/{}", self.host, tarball.digest);
        let mut response = self.get(&url, None)?;
        // One byte past the expected size is enough to see that it's too long.
        let mut body = response.body_mut().as_reader().take(tarball.size + 1);
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; 1 << 16];
        let mut done = 0;
        loop {
            let read = match body.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(RegistryError::Download(err)),
            };
            hasher.update(&buffer[..read]);
            to.write_all(&buffer[..read])
                .map_err(RegistryError::Download)?;
            done += read as u64;
            progress(done);
        }
        check(&tarball.digest, &hex(&hasher.finalize()))
    }

    /// The index or manifest `reference` (a tag or a digest) names.
    fn document(
        &self,
        reference: &str,
        media_type: &str,
        name: &str,
    ) -> Result<Vec<u8>, RegistryError> {
        let url = format!("{}/v2/{REPOSITORY}/manifests/{reference}", self.host);
        let mut response = match self.get(&url, Some(media_type)) {
            Err(RegistryError::Status { status: 404, .. }) => {
                return Err(RegistryError::NotPublished(name.to_string()));
            }
            response => response?,
        };
        read_document(response.body_mut())
    }

    fn get(
        &self,
        url: &str,
        accept: Option<&str>,
    ) -> Result<ureq::http::Response<ureq::Body>, RegistryError> {
        let host = || {
            let rest = self.host.split_once("://").map_or("", |(_, rest)| rest);
            rest.to_string()
        };
        let mut request = self.agent.get(url);
        if let Some(accept) = accept {
            request = request.header("Accept", accept);
        }
        // The registry redirects downloads to a storage host. ureq doesn't pass this
        // header on to another host.
        if let Some(token) = &self.token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        let response = request.call().map_err(|source| RegistryError::Request {
            host: host(),
            source: Box::new(source),
        })?;
        match response.status().as_u16() {
            200 => Ok(response),
            status => Err(RegistryError::Status {
                host: host(),
                status,
            }),
        }
    }
}

/// This host's OCI platform: OCI names platforms the way Go does.
fn platform() -> (&'static str, &'static str) {
    let os = match env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    let arch = match env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        arch => arch,
    };
    (os, arch)
}

fn read_document(body: &mut ureq::Body) -> Result<Vec<u8>, RegistryError> {
    let mut bytes = Vec::new();
    body.as_reader()
        .take(MAX_DOCUMENT)
        .read_to_end(&mut bytes)
        .map_err(RegistryError::Download)?;
    Ok(bytes)
}

fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, RegistryError> {
    serde_json::from_slice(bytes).map_err(|err| RegistryError::Format(err.to_string()))
}

fn check_type(artifact_type: Option<&str>) -> Result<(), RegistryError> {
    match artifact_type {
        Some(ARTIFACT_TYPE) => Ok(()),
        Some(other) => Err(RegistryError::Format(format!("its type is `{other}`"))),
        None => Err(RegistryError::Format("it has no artifact type".into())),
    }
}

fn check(expected: &str, actual: &str) -> Result<(), RegistryError> {
    if expected == actual {
        return Ok(());
    }
    Err(RegistryError::Digest {
        expected: expected.to_string(),
        actual: actual.to_string(),
    })
}

fn digest_of(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(hash: &[u8]) -> String {
    let mut out = String::from("sha256:");
    for byte in hash {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::{BufRead as _, BufReader};
    use std::net::TcpListener;

    /// Serves `pages` (path to body) over HTTP on this machine for the test's life.
    fn serve(pages: HashMap<String, Vec<u8>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let request = lines.next().unwrap().unwrap();
                while lines.next().is_some_and(|line| !line.unwrap().is_empty()) {}
                let path = request.split(' ').nth(1).unwrap();
                let (status, body) = match pages.get(path) {
                    Some(body) => ("200 OK", &body[..]),
                    None => ("404 Not Found", &b"{}"[..]),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(body).unwrap();
            }
        });
        format!("http://{address}")
    }

    const NAME: &str = "llvm-23.1.6-1";

    /// The pages of a published toolchain, with `tarball` for linux/amd64, and its
    /// index digest.
    fn publish(tarball: &[u8], artifact_type: &str) -> (HashMap<String, Vec<u8>>, String) {
        let page = |kind: &str, name: &str| format!("/v2/{REPOSITORY}/{kind}/{name}");
        let manifest = serde_json::json!({
            "artifactType": artifact_type,
            "layers": [{
                "mediaType": LAYER_TYPE, "digest": digest_of(tarball), "size": tarball.len(),
            }],
        })
        .to_string();
        let index = serde_json::json!({
            "artifactType": artifact_type,
            "manifests": [{
                "mediaType": MANIFEST_TYPE,
                "digest": digest_of(manifest.as_bytes()),
                "size": manifest.len(),
                "platform": { "os": "linux", "architecture": "amd64" },
            }],
        })
        .to_string();
        let digest = digest_of(index.as_bytes());
        let pages = HashMap::from([
            (page("blobs", &digest_of(tarball)), tarball.to_vec()),
            (
                page("manifests", &digest_of(manifest.as_bytes())),
                manifest.into_bytes(),
            ),
            (page("manifests", NAME), index.clone().into_bytes()),
            (page("manifests", &digest), index.into_bytes()),
        ]);
        (pages, digest)
    }

    fn find(registry: &Registry, digest: Option<&str>) -> Result<Tarball, RegistryError> {
        registry.find_for(NAME, digest, "linux", "amd64")
    }

    #[test]
    fn follows_the_index_to_the_tarball() {
        let (pages, digest) = publish(b"a toolchain", ARTIFACT_TYPE);
        let registry = Registry::at(&serve(pages));
        for known in [None, Some(&digest[..])] {
            let tarball = find(&registry, known).unwrap();
            assert_eq!(tarball.index, digest);
            assert_eq!(tarball.size, 11);
            let mut got = Vec::new();
            let mut seen = 0;
            registry
                .download(&tarball, &mut got, |done| seen = done)
                .unwrap();
            assert_eq!((&got[..], seen), (&b"a toolchain"[..], 11));
        }
    }

    #[test]
    fn anything_that_was_changed_is_refused() {
        // Every page in turn, with a byte added.
        let (pages, digest) = publish(b"a toolchain", ARTIFACT_TYPE);
        let checked: Vec<_> = pages.keys().filter(|p| p.contains("sha256:")).collect();
        assert_eq!(checked.len(), 3);
        for page in checked {
            let mut changed = pages.clone();
            changed.get_mut(page).unwrap().push(b' ');
            let registry = Registry::at(&serve(changed));
            let result = find(&registry, Some(&digest))
                .and_then(|tarball| registry.download(&tarball, &mut Vec::new(), |_| ()));
            assert!(
                matches!(result, Err(RegistryError::Digest { .. })),
                "{page}: {result:?}"
            );
        }
    }

    #[test]
    fn a_cut_off_download_is_refused() {
        let (mut pages, _) = publish(b"a toolchain", ARTIFACT_TYPE);
        let blob = pages
            .keys()
            .find(|p| p.contains("/blobs/"))
            .unwrap()
            .clone();
        pages.get_mut(&blob).unwrap().truncate(4);
        let registry = Registry::at(&serve(pages));
        let tarball = find(&registry, None).unwrap();
        let result = registry.download(&tarball, &mut Vec::new(), |_| ());
        assert!(matches!(result, Err(RegistryError::Digest { .. })));
    }

    #[test]
    fn says_what_is_not_published() {
        let (pages, _) = publish(b"a toolchain", ARTIFACT_TYPE);
        let registry = Registry::at(&serve(pages));
        let error = registry.find("llvm-99.1.0-1", None).unwrap_err();
        assert_eq!(
            error.to_string(),
            "toolchain `llvm-99.1.0-1` isn't published"
        );
        let error = registry
            .find_for(NAME, None, "darwin", "arm64")
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "toolchain `llvm-23.1.6-1` isn't published for darwin/arm64"
        );
    }

    #[test]
    fn a_newer_format_is_refused() {
        let (pages, _) = publish(b"a toolchain", "application/vnd.yam.toolchain.v2");
        let registry = Registry::at(&serve(pages));
        let error = find(&registry, None).unwrap_err().to_string();
        assert!(error.contains("vnd.yam.toolchain.v2"), "{error}");
    }
}
