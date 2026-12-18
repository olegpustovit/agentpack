use base64::Engine;
use flate2::{write::GzEncoder, Compression};
use std::{fs::File, io, path::Path, sync::atomic::AtomicBool};
use tar::{Builder, EntryType, Header};

use gix::protocol::transport::client::blocking_io::http;
use std::io::Write;

fn transport(token: &str) -> Result<http::Options, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let certificates = std::env::var_os("SSL_CERT_FILE")
        .map(std::fs::read)
        .transpose()
        .map_err(|error| error.to_string())?
        .map(|pem| reqwest::Certificate::from_pem_bundle(&pem))
        .transpose()
        .map_err(|error| error.to_string())?
        .unwrap_or_default();
    let extra_headers = if token.is_empty() {
        Vec::new()
    } else {
        vec![format!("Authorization: Basic {}", basic(token))]
    };
    let client = http::reqwest::Options {
        configure_client: Some(Box::new(move |builder| {
            Ok(builder
                .timeout(std::time::Duration::from_secs(60))
                .tls_certs_merge(certificates.clone()))
        })),
        ..Default::default()
    };
    Ok(http::Options {
        extra_headers,
        follow_redirects: http::options::FollowRedirects::None,
        backend: Some(std::sync::Arc::new(std::sync::Mutex::new(client))),
        ..Default::default()
    })
}

fn basic(token: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}"))
}

fn redact(message: String, token: &str) -> String {
    if token.is_empty() {
        message
    } else {
        message
            .replace(token, "<redacted>")
            .replace(&basic(token), "<redacted>")
    }
}

pub(super) fn refs(cache: &Path, url: &str, token: &str) -> Result<Vec<u8>, String> {
    let options = transport(token)?;
    let scratch = tempfile::tempdir_in(cache).map_err(|error| error.to_string())?;
    let repo = gix::ThreadSafeRepository::init_opts(
        scratch.path(),
        gix::create::Kind::Bare,
        Default::default(),
        gix::open::Options::isolated(),
    )
    .map_err(|error| error.to_string())?
    .to_thread_local();
    let remote = repo
        .remote_at_without_url_rewrite(url)
        .map_err(|error| error.to_string())?;
    let mut connection = remote
        .connect(gix::remote::Direction::Fetch)
        .map_err(|error| error.to_string())?;
    connection.set_credentials(|_| Ok(None));
    connection.set_transport_options(Box::new(options));
    let (refs, _) = connection
        .ref_map(
            gix::progress::Discard,
            gix::remote::ref_map::Options {
                prefix_from_spec_as_filter_on_remote: false,
                ..Default::default()
            },
        )
        .map_err(|error| redact(error.to_string(), token))?;
    let mut listing = Vec::new();
    for reference in refs.remote_refs {
        let (name, object, peeled) = reference.unpack();
        for (object, suffix) in [(object, b"\n".as_slice()), (peeled, b"^{}\n".as_slice())] {
            if let Some(object) = object {
                write!(listing, "{object} ").expect("writing to memory cannot fail");
                listing.extend_from_slice(name.as_ref());
                listing.extend_from_slice(suffix);
            }
        }
        if listing.len() > 32 << 20 {
            return Err("GitHub Git advertisement is larger than 32 MiB".into());
        }
    }
    Ok(listing)
}

pub(super) fn archive(cache: &Path, url: &str, commit: &str, token: &str) -> Result<File, String> {
    let options = transport(token)?;
    let scratch = tempfile::tempdir_in(cache).map_err(|error| error.to_string())?;
    let error = |message| redact(message, token);
    let mut fetch = gix::clone::PrepareFetch::new(
        url,
        scratch.path(),
        gix::create::Kind::Bare,
        Default::default(),
        gix::open::Options::isolated(),
    )
    .map_err(|err| error(err.to_string()))?
    .with_revision(Some(commit))
    .map_err(|err| error(err.to_string()))?
    .with_shallow(gix::remote::fetch::Shallow::DepthAtRemote(
        std::num::NonZeroU32::MIN,
    ))
    .configure_connection(move |connection| {
        connection.set_credentials(|_| Ok(None));
        connection.set_transport_options(Box::new(options.clone()));
        Ok(())
    });
    let (repo, _) = fetch
        .fetch_only(gix::progress::Discard, &AtomicBool::new(false))
        .map_err(|err| error(err.to_string()))?;
    let commit = gix::ObjectId::from_hex(commit.as_bytes()).map_err(|err| err.to_string())?;
    let commit = repo.find_commit(commit).map_err(|err| err.to_string())?;
    let tree = commit.tree().map_err(|err| err.to_string())?;
    let files = tree
        .traverse()
        .breadthfirst
        .files()
        .map_err(|err| err.to_string())?;
    let file = tempfile::tempfile_in(cache).map_err(|err| err.to_string())?;
    let mut archive = Builder::new(GzEncoder::new(file, Compression::fast()));
    let mut bytes = 0u64;
    for entry in files {
        use gix::objs::tree::EntryKind;
        let (mode, kind) = match entry.mode.kind() {
            EntryKind::Blob => (0o644, EntryType::Regular),
            EntryKind::BlobExecutable => (0o755, EntryType::Regular),
            EntryKind::Link => (0o777, EntryType::Symlink),
            _ => continue,
        };
        let blob = repo.find_blob(entry.oid).map_err(|err| err.to_string())?;
        let data = &blob.data;
        bytes = bytes.saturating_add(data.len() as u64);
        if bytes > 1 << 30 {
            return Err("Git archive is larger than 1024 MiB".into());
        }
        let name = std::str::from_utf8(entry.filepath.as_ref())
            .map_err(|_| "non-UTF-8 Git archive path")?;
        let path = Path::new("archive").join(name);
        let mut header = Header::new_gnu();
        header.set_entry_type(kind);
        header.set_mode(mode);
        if kind == EntryType::Symlink {
            header.set_size(0);
            let target = std::str::from_utf8(data).map_err(|_| "non-UTF-8 Git link target")?;
            archive.append_link(&mut header, &path, target)
        } else {
            header.set_size(data.len() as u64);
            archive.append_data(&mut header, &path, data.as_slice())
        }
        .map_err(|err| err.to_string())?;
    }
    archive
        .into_inner()
        .and_then(|gzip| gzip.finish())
        .map_err(|err: io::Error| err.to_string())
}
