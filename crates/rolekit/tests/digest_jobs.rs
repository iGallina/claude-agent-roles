//! The job files of the digest.

/// Under launchd a job gets no `PATH` but the one in its file, and the `paseo` launcher calls
/// `dirname`, `readlink` and `env` by name.
#[test]
fn both_job_files_keep_the_system_directories_on_the_path() {
    for job in [
        include_str!("../../../templates/digest/rolekit-digest-tick.plist"),
        include_str!("../../../templates/digest/rolekit-digest-fallback.plist"),
    ] {
        assert!(
            job.contains("<key>PATH</key><string>@PATH@:/usr/bin:/bin:/usr/sbin:/sbin</string>"),
            "{job}"
        );
    }
}
