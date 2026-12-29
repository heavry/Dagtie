use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
static ID: AtomicUsize = AtomicUsize::new(0);
pub struct TestRepo(pub PathBuf);
impl TestRepo {
    pub fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "rust-agent-m3-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        let repo = Self(p);
        repo.git(&["init", "-q", "-b", "main"]);
        fs::write(repo.0.join("base.txt"), "initial").unwrap();
        repo.git(&["add", "base.txt"]);
        repo.git(&["commit", "-qm", "initial"]);
        repo
    }
    pub fn git(&self, args: &[&str]) -> String {
        let out = Command::new("/usr/bin/git")
            .current_dir(&self.0)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }
}
impl Drop for TestRepo {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
