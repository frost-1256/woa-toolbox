//! UEFI images: a local library, downloads from GitHub Actions, and the check for the `0x101` fix.
//!
//! An image is only ever started from RAM. There is no code that writes one to the phone.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::logging::Secret;
use crate::profile::{DeviceProfile, UefiProfile};
use crate::{Error, Result, sha256_hex};

pub const REPOSITORY: &str = "frost-1256/Mu-Silicium";
pub const MAIN_BRANCH: &str = "main";
pub const ARTIFACT: &str = "uefi-spacewar";
/// First commit with the IRM fix. Older images need `numproc=4` or crash with 0x101.
pub const IRM_FIX_COMMIT: &str = "200bed848af1feb2a10900ee1e0ca285c0ebb1b8";
pub const IRM_TAG: &str = "irm-fix";
const MAX_IMAGE: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageInfo {
    pub sha256: String,
    pub size: u64,
    pub header_version: u32,
}

/// Accepts Android boot images only.
pub fn inspect(bytes: &[u8]) -> Result<ImageInfo> {
    if bytes.len() as u64 > MAX_IMAGE {
        return Err(Error::invalid("ブートイメージにしては大きすぎます"));
    }
    if !bytes.starts_with(b"ANDROID!") {
        return Err(Error::invalid("Android ブートイメージ（ANDROID!）ではありません"));
    }
    // Page size of every header version is at least 2048, and a kernel always follows the header.
    if bytes.len() < 4096 {
        return Err(Error::invalid("ブートイメージが途中で切れています"));
    }
    let word = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let (kernel_size, header_version) = (word(8), word(40));
    if header_version > 4 {
        return Err(Error::invalid(format!("ヘッダーのバージョンが不正です: {header_version}")));
    }
    if kernel_size == 0 || u64::from(kernel_size) > bytes.len() as u64 {
        return Err(Error::invalid(format!("カーネルのサイズがファイルと合いません: {kernel_size}")));
    }
    Ok(ImageInfo { sha256: sha256_hex(bytes), size: bytes.len() as u64, header_version })
}

// ------------------------------------------------------------------------------------------- library

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// File name inside the library folder.
    pub file: String,
    #[serde(flatten)]
    pub info: ImageInfo,
    pub added_at: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub note: String,
    /// Where it came from, for downloads.
    #[serde(default)]
    pub source: Option<String>,
}

impl Entry {
    pub fn has_irm_fix(&self) -> bool {
        self.tags.iter().any(|t| t == IRM_TAG)
    }
}

#[derive(Debug, Clone)]
pub struct Library {
    dir: PathBuf,
}

impl Library {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn index(&self) -> PathBuf {
        self.dir.join("index.json")
    }

    pub fn path(&self, entry: &Entry) -> PathBuf {
        self.dir.join(&entry.file)
    }

    /// Newest first.
    pub fn list(&self) -> Result<Vec<Entry>> {
        match std::fs::read(self.index()) {
            Ok(bytes) => {
                let entries: Vec<Entry> = serde_json::from_slice(&bytes)?;
                match entries.iter().find(|e| !is_file_name(&e.file)) {
                    Some(bad) => Err(Error::invalid(format!("ライブラリの索引に不正な名前があります: {}", bad.file))),
                    None => Ok(entries),
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(Error::io(self.index().display(), e)),
        }
    }

    fn save(&self, entries: &[Entry]) -> Result<()> {
        std::fs::create_dir_all(&self.dir).map_err(|e| Error::io(self.dir.display(), e))?;
        crate::settings::write_atomic(&self.index(), &serde_json::to_vec_pretty(entries)?)
    }

    pub fn find(&self, sha256: &str) -> Result<Entry> {
        self.list()?
            .into_iter()
            .find(|e| e.info.sha256 == sha256)
            .ok_or_else(|| Error::invalid("このイメージはライブラリにありません"))
    }

    pub fn import(&self, path: &Path) -> Result<Entry> {
        let size = std::fs::metadata(path).map_err(|e| Error::io(path.display(), e))?.len();
        if size > MAX_IMAGE {
            return Err(Error::invalid("ブートイメージにしては大きすぎます"));
        }
        let bytes = std::fs::read(path).map_err(|e| Error::io(path.display(), e))?;
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("uefi.img");
        self.add(name, &bytes, Vec::new(), None)
    }

    /// Adds an image. The same content is never stored twice.
    pub fn add(&self, name: &str, bytes: &[u8], tags: Vec<String>, source: Option<String>) -> Result<Entry> {
        let info = inspect(bytes)?;
        let mut entries = self.list()?;
        if let Some(known) = entries.iter_mut().find(|e| e.info.sha256 == info.sha256) {
            for tag in tags {
                if !known.tags.contains(&tag) {
                    known.tags.push(tag);
                }
            }
            known.source = source.or(known.source.take());
            let known = known.clone();
            if !self.path(&known).is_file() {
                std::fs::write(self.path(&known), bytes)?;
            }
            self.save(&entries)?;
            return Ok(known);
        }
        let mut file = sanitize(name);
        if entries.iter().any(|e| e.file.eq_ignore_ascii_case(&file)) || self.dir.join(&file).exists() {
            file = format!("{}-{file}", &info.sha256[..8]);
        }
        let entry = Entry { file, info, added_at: crate::backup::timestamp(), tags, note: String::new(), source };
        std::fs::create_dir_all(&self.dir).map_err(|e| Error::io(self.dir.display(), e))?;
        std::fs::write(self.path(&entry), bytes).map_err(|e| Error::io(&entry.file, e))?;
        entries.insert(0, entry.clone());
        self.save(&entries)?;
        Ok(entry)
    }

    pub fn annotate(&self, sha256: &str, note: &str, tags: Vec<String>) -> Result<()> {
        let mut entries = self.list()?;
        let entry = entries
            .iter_mut()
            .find(|e| e.info.sha256 == sha256)
            .ok_or_else(|| Error::invalid("このイメージはライブラリにありません"))?;
        entry.note = note.trim().to_owned();
        entry.tags = tags;
        self.save(&entries)
    }

    /// The path of an unchanged image. Fails when the file no longer matches its hash.
    pub fn verified_path(&self, sha256: &str) -> Result<PathBuf> {
        let entry = self.find(sha256)?;
        let path = self.path(&entry);
        let bytes = std::fs::read(&path).map_err(|e| Error::io(path.display(), e))?;
        if inspect(&bytes)?.sha256 != sha256 {
            return Err(Error::blocked(format!("{} の内容が登録時と違います（SHA-256 不一致）", entry.file)));
        }
        Ok(path)
    }
}

fn is_file_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\', ':'])
}

fn sanitize(name: &str) -> String {
    let clean: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-+".contains(c) { c } else { '_' }).collect();
    let clean = clean.trim_start_matches(['.', '-']).to_owned();
    if clean.is_empty() { "uefi.img".into() } else { clean }
}

// -------------------------------------------------------------------------------------------- GitHub

#[derive(Debug, Clone, Default)]
pub struct Response {
    pub status: u16,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

/// One GET request without following redirects.
pub trait Http: Send + Sync {
    fn get(&self, url: &str, token: Option<&Secret>) -> Result<Response>;
}

pub struct RealHttp {
    agent: ureq::Agent,
}

impl Default for RealHttp {
    fn default() -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(120)))
            // Generic on purpose: no user or project details go to the server.
            .user_agent("woa-toolbox")
            .build()
            .into();
        Self { agent }
    }
}

impl Http for RealHttp {
    fn get(&self, url: &str, token: Option<&Secret>) -> Result<Response> {
        let mut request = self.agent.get(url).header("Accept", "application/vnd.github+json");
        if let Some(token) = token.filter(|t| !t.is_empty()) {
            request = request.header("Authorization", &format!("Bearer {}", token.expose()));
        }
        let mut response = request.call().map_err(|e| Error::io("GitHub に接続できません", e))?;
        let location = response.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_owned);
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_IMAGE)
            .read_to_vec()
            .map_err(|e| Error::io("GitHub からの受信に失敗しました", e))?;
        Ok(Response { status: response.status().as_u16(), location, body })
    }
}

/// A build of the UEFI that can be downloaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Build {
    pub run_number: u64,
    pub branch: String,
    pub commit: String,
    pub created_at: String,
    pub size: u64,
    /// Contains the required fix (e.g. IRM fix on spacewar). `None` when not applicable or unknown.
    pub irm_fix: Option<bool>,
    #[serde(skip)]
    artifact_id: u64,
    #[serde(skip)]
    digest: Option<String>,
    #[serde(skip)]
    main_branch: String,
    #[serde(skip)]
    image_prefix: String,
}

impl Build {
    pub fn is_main(&self) -> bool {
        let main = if self.main_branch.is_empty() { MAIN_BRANCH } else { self.main_branch.as_str() };
        self.branch == main
    }

    pub fn image_name(&self) -> String {
        let prefix = if self.image_prefix.is_empty() { "Mu-spacewar" } else { self.image_prefix.as_str() };
        format!("{prefix}-run{}-{}.img", self.run_number, &self.commit[..self.commit.len().min(8)])
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Builds {
    pub builds: Vec<Build>,
    /// Newest commit of `main`. Differs from the newest build when `main` was not built since.
    pub main_head: Option<String>,
    /// Label of the required fix check when configured by the device profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_fix_label: Option<String>,
}

impl Builds {
    /// The newest recommended build. When a required fix commit is configured, prefers builds with that fix.
    pub fn recommended(&self) -> Option<&Build> {
        if self.required_fix_label.is_some() || self.builds.iter().any(|b| b.irm_fix.is_some()) {
            let fixed = |b: &&Build| b.irm_fix == Some(true);
            self.builds.iter().filter(fixed).find(|b| b.is_main()).or_else(|| self.builds.iter().find(fixed))
        } else {
            self.builds.iter().find(|b| b.is_main()).or_else(|| self.builds.first())
        }
    }

    /// What the user has to know before choosing.
    pub fn warning(&self) -> Option<String> {
        let has_fix_policy = self.required_fix_label.is_some() || self.builds.iter().any(|b| b.irm_fix.is_some());
        if !has_fix_policy {
            return None;
        }
        let label = self.required_fix_label.as_deref().unwrap_or("IRM 修正（0x101 対策）");
        let main = self.builds.iter().find(|b| b.is_main());
        match (main, self.recommended()) {
            (Some(m), _) if m.irm_fix == Some(true) => None,
            (_, Some(best)) => Some(format!(
                "main には {label}入りのビルドがまだありません。修正入りで最新なのは #{}（{}）です",
                best.run_number, best.branch
            )),
            _ => Some(format!("{label}入りのビルドが見つかりません")),
        }
    }
}

#[derive(Deserialize)]
struct RunList {
    workflow_runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Run {
    id: u64,
    run_number: u64,
    head_sha: String,
    #[serde(default)]
    head_branch: Option<String>,
    created_at: String,
}

#[derive(Deserialize)]
struct ArtifactList {
    artifacts: Vec<Artifact>,
}

#[derive(Deserialize)]
struct Artifact {
    id: u64,
    size_in_bytes: u64,
    expired: bool,
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    workflow_run: Option<ArtifactRun>,
}

#[derive(Deserialize)]
struct ArtifactRun {
    id: u64,
}

#[derive(Deserialize)]
struct Comparison {
    status: String,
}

#[derive(Deserialize)]
struct Branch {
    commit: BranchCommit,
}

#[derive(Deserialize)]
struct BranchCommit {
    sha: String,
}

pub struct GitHub<'a> {
    http: &'a dyn Http,
    token: Secret,
    profile: UefiProfile,
}

impl<'a> GitHub<'a> {
    pub fn new(http: &'a dyn Http, token: Secret) -> Self {
        Self::for_profile(http, token, DeviceProfile::spacewar().uefi)
    }

    pub fn for_profile(http: &'a dyn Http, token: Secret, profile: UefiProfile) -> Self {
        Self { http, token, profile }
    }

    fn repo(&self) -> Result<&str> {
        let repo = self.profile.repository.trim();
        if repo.is_empty() {
            return Err(Error::invalid("このデバイスプロファイルには UEFI の GitHub リポジトリが設定されていません"));
        }
        Ok(repo)
    }

    fn api<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        let repo = self.repo()?;
        let url = format!("https://api.github.com/repos/{repo}/{path}");
        let response = self.http.get(&url, Some(&self.token))?;
        match response.status {
            200 => serde_json::from_slice(&response.body)
                .map_err(|e| Error::invalid(format!("GitHub の応答を解釈できません: {e}"))),
            status => Err(status_error(status)),
        }
    }

    /// Successful builds whose artifact still exists, newest first.
    pub fn builds(&self) -> Result<Builds> {
        if !self.profile.has_github() {
            return Err(Error::invalid("このデバイスプロファイルには UEFI の GitHub Actions 設定がありません"));
        }
        let workflow = &self.profile.workflow;
        let artifact_name = &self.profile.artifact;
        let main_branch =
            if self.profile.main_branch.trim().is_empty() { MAIN_BRANCH } else { self.profile.main_branch.trim() };
        let image_prefix =
            if self.profile.image_prefix.trim().is_empty() { "Mu-woa" } else { self.profile.image_prefix.trim() };

        let runs: RunList = self.api(&format!("actions/workflows/{workflow}/runs?status=success&per_page=30"))?;
        let artifacts: ArtifactList = self.api(&format!("actions/artifacts?name={artifact_name}&per_page=50"))?;
        let mut builds = Vec::new();
        for run in runs.workflow_runs {
            let artifact = artifacts
                .artifacts
                .iter()
                .find(|a| !a.expired && a.workflow_run.as_ref().is_some_and(|r| r.id == run.id));
            if let Some(artifact) = artifact.filter(|_| is_commit(&run.head_sha)) {
                builds.push(Build {
                    run_number: run.run_number,
                    branch: run.head_branch.unwrap_or_default(),
                    commit: run.head_sha,
                    created_at: run.created_at,
                    size: artifact.size_in_bytes,
                    irm_fix: None,
                    artifact_id: artifact.id,
                    digest: artifact.digest.clone(),
                    main_branch: main_branch.to_owned(),
                    image_prefix: image_prefix.to_owned(),
                });
            }
        }
        if let Some(fix_commit) = self.profile.required_fix_commit.as_deref().filter(|c| !c.is_empty()) {
            // One request per commit; without a token GitHub allows only 60 an hour.
            let mut known: Vec<(String, Option<bool>)> = Vec::new();
            for build in &mut builds {
                let answer = known.iter().find(|(c, _)| *c == build.commit).map(|(_, a)| *a);
                build.irm_fix = match answer {
                    Some(answer) => answer,
                    None if known.len() < 8 => {
                        let answer = self.contains_fix(fix_commit, &build.commit).ok();
                        known.push((build.commit.clone(), answer));
                        answer
                    }
                    None => None,
                };
            }
        }
        let main_head = self.api::<Branch>(&format!("branches/{main_branch}")).ok().map(|b| b.commit.sha);
        Ok(Builds { builds, main_head, required_fix_label: self.profile.required_fix_label.clone() })
    }

    fn contains_fix(&self, fix_commit: &str, commit: &str) -> Result<bool> {
        let result: Comparison = self.api(&format!("compare/{fix_commit}...{commit}"))?;
        Ok(matches!(result.status.as_str(), "identical" | "ahead"))
    }

    /// Downloads a build and returns the boot image inside.
    pub fn download(&self, build: &Build) -> Result<Vec<u8>> {
        if self.token.is_empty() {
            return Err(Error::invalid(
                "Actions の成果物のダウンロードには GitHub トークンが必要です（Actions の読み取り権限だけで十分です）",
            ));
        }
        let repo = self.repo()?;
        let url = format!("https://api.github.com/repos/{repo}/actions/artifacts/{}/zip", build.artifact_id);
        let mut response = self.http.get(&url, Some(&self.token))?;
        if (300..400).contains(&response.status) {
            let target = response
                .location
                .filter(|l| l.starts_with("https://"))
                .ok_or_else(|| Error::invalid("GitHub からの転送先が不正です"))?;
            // The storage server must not see the token.
            response = self.http.get(&target, None)?;
        }
        if response.status != 200 {
            return Err(status_error(response.status));
        }
        if let Some(wanted) = build.digest.as_deref().and_then(|d| d.strip_prefix("sha256:"))
            && !wanted.eq_ignore_ascii_case(&sha256_hex(&response.body))
        {
            return Err(Error::invalid("ダウンロードした zip の SHA-256 が GitHub の記録と一致しません"));
        }
        image_from_zip(&response.body)
    }
}

fn status_error(status: u16) -> Error {
    Error::Io(match status {
        401 => "GitHub トークンが無効です（401）".into(),
        403 | 429 => format!("GitHub に拒否されました（{status}）。回数制限か、トークンの権限不足です"),
        404 => "GitHub に見つかりません（404）。トークンの権限も確認してください".into(),
        410 => "成果物の保存期限が切れています（410）".into(),
        other => format!("GitHub がエラーを返しました（{other}）"),
    })
}

fn is_commit(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The single Android boot image in an artifact.
fn image_from_zip(bytes: &[u8]) -> Result<Vec<u8>> {
    let broken = |e: zip::result::ZipError| Error::invalid(format!("zip を読めません: {e}"));
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(broken)?;
    let mut found = None;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).map_err(broken)?;
        if !file.is_file() || file.size() > MAX_IMAGE {
            continue;
        }
        let mut data = Vec::new();
        // The size in the zip is only a claim, so the limit counts real bytes.
        (&mut file).take(MAX_IMAGE + 1).read_to_end(&mut data)?;
        if data.starts_with(b"ANDROID!") {
            inspect(&data)?;
            if found.replace(data).is_some() {
                return Err(Error::invalid("成果物にブートイメージが複数あります"));
            }
        }
    }
    found.ok_or_else(|| Error::invalid("成果物にブートイメージがありません"))
}

/// A minimal valid boot image, for the tests and the simulated phone.
pub fn example_image(seed: u8) -> Vec<u8> {
    let mut image = vec![seed; 8192];
    image[..8].copy_from_slice(b"ANDROID!");
    image[8..12].copy_from_slice(&4096u32.to_le_bytes());
    image[40..44].copy_from_slice(&2u32.to_le_bytes());
    image
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{SimHttp, zip_with};

    #[test]
    fn only_android_boot_images_are_accepted() {
        let good = example_image(1);
        let info = inspect(&good).unwrap();
        assert_eq!((info.size, info.header_version), (8192, 2));
        assert_eq!(info.sha256, sha256_hex(&good));
        let message = |bytes: &[u8]| inspect(bytes).unwrap_err().to_string();
        assert!(message(b"").contains("ANDROID!"));
        assert!(message(&[0u8; 8192]).contains("ANDROID!"));
        assert!(message(b"android!").contains("ANDROID!"));
        assert!(message(&good[..100]).contains("途中"));
        let mut bad = good.clone();
        bad[8..12].copy_from_slice(&1_000_000u32.to_le_bytes());
        assert!(message(&bad).contains("カーネル"));
        let mut bad = good;
        bad[40..44].copy_from_slice(&9u32.to_le_bytes());
        assert!(message(&bad).contains("バージョン"));
    }

    #[test]
    fn library_adds_annotates_and_detects_changes() {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::new(dir.path().join("uefi"));
        assert!(library.list().unwrap().is_empty());
        let source = dir.path().join("Mu spacewar(1).img");
        std::fs::write(&source, example_image(1)).unwrap();
        let first = library.import(&source).unwrap();
        assert_eq!(first.file, "Mu_spacewar_1_.img");
        // The same bytes again: tags are merged, no second file.
        let again = library.add("other.img", &example_image(1), vec![IRM_TAG.into()], None).unwrap();
        assert_eq!(again.file, first.file);
        assert!(again.has_irm_fix());
        let second = library.add("Mu_spacewar_1_.img", &example_image(2), Vec::new(), None).unwrap();
        assert_ne!(second.file, first.file);
        assert_eq!(library.list().unwrap().len(), 2);

        library.annotate(&first.info.sha256, " 常用 ", vec!["daily".into()]).unwrap();
        let entry = library.find(&first.info.sha256).unwrap();
        assert_eq!((entry.note.as_str(), entry.tags.as_slice()), ("常用", &["daily".to_owned()][..]));

        library.verified_path(&first.info.sha256).unwrap();
        std::fs::write(library.path(&first), example_image(3)).unwrap();
        assert!(matches!(library.verified_path(&first.info.sha256), Err(Error::Blocked(_))));
    }

    #[test]
    fn library_index_cannot_point_outside() {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::new(dir.path());
        library.add("a.img", &example_image(1), Vec::new(), None).unwrap();
        let text = std::fs::read_to_string(dir.path().join("index.json")).unwrap();
        std::fs::write(dir.path().join("index.json"), text.replace("a.img", "../a.img")).unwrap();
        assert!(library.list().is_err());
        assert_eq!(sanitize("..\\..\\x y.img"), "_.._x_y.img");
        assert_eq!(sanitize("日本"), "__");
    }

    #[test]
    fn builds_know_whether_they_have_the_fix() {
        let http = SimHttp::default();
        let list = GitHub::new(&http, Secret::default()).builds().unwrap();
        let summary: Vec<_> = list.builds.iter().map(|b| (b.run_number, b.irm_fix)).collect();
        assert_eq!(summary, [(86, Some(true)), (82, Some(false))], "expired artifacts are left out");
        assert_eq!(list.recommended().unwrap().run_number, 86);
        assert!(list.warning().unwrap().contains("#86"));
        assert_eq!(list.builds[0].image_name(), "Mu-spacewar-run86-200bed84.img");
    }

    #[test]
    fn main_is_preferred_once_it_has_the_fix() {
        let http = SimHttp::default();
        let mut list = GitHub::new(&http, Secret::default()).builds().unwrap();
        list.builds[1].irm_fix = Some(true);
        assert_eq!(list.recommended().unwrap().run_number, 82);
        assert_eq!(list.warning(), None);
    }

    #[test]
    fn download_sends_the_token_to_github_only() {
        let zip = zip_with(&[("readme.txt", b"x".to_vec()), ("Mu-spacewar.img", example_image(7))]);
        let digest = format!("sha256:{}", sha256_hex(&zip));
        let http = SimHttp::new(zip, Some(digest));
        let github = GitHub::new(&http, Secret::new("token-for-test"));
        let list = github.builds().unwrap();
        assert_eq!(github.download(&list.builds[0]).unwrap(), example_image(7));
        for (url, with_token) in &http.requests() {
            assert_eq!(*with_token, url.starts_with("https://api.github.com/"), "{url}");
            assert!(!url.contains("token-for-test"));
        }
    }

    #[test]
    fn bad_downloads_are_refused() {
        let token = || Secret::new("token-for-test");
        let try_zip = |zip: Vec<u8>, digest: Option<String>| {
            let http = SimHttp::new(zip, digest);
            let github = GitHub::new(&http, token());
            let list = github.builds().unwrap();
            github.download(&list.builds[0]).unwrap_err().to_string()
        };
        assert!(try_zip(b"no zip".to_vec(), None).contains("zip"));
        assert!(try_zip(zip_with(&[("a.txt", b"x".to_vec())]), None).contains("ありません"));
        assert!(try_zip(zip_with(&[("a", example_image(1)), ("b", example_image(2))]), None).contains("複数"));
        assert!(try_zip(zip_with(&[("a", example_image(1))]), Some("sha256:00".into())).contains("SHA-256"));
        let http = SimHttp::default();
        let github = GitHub::new(&http, Secret::default());
        let list = github.builds().unwrap();
        assert!(github.download(&list.builds[0]).unwrap_err().to_string().contains("トークン"));
    }
}
