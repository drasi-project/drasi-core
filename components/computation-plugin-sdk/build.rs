use std::process::Command;

fn main() {
    println!(
        "cargo:rustc-env=DRASI_COMPUTATION_TARGET={}",
        std::env::var("TARGET").expect("Cargo supplies TARGET")
    );

    // Build provenance for the plugin information extension. Development builds
    // use stable placeholders so every commit or build does not invalidate the
    // SDK and each plugin built on it; release builds or the opt-in variables
    // embed the actual values.
    let release = std::env::var("PROFILE").as_deref() == Ok("release");
    let git_commit = if release || std::env::var_os("DRASI_EMBED_GIT_SHA").is_some() {
        git(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into())
    } else {
        "dev".into()
    };
    println!("cargo:rustc-env=DRASI_COMPUTATION_GIT_COMMIT={git_commit}");
    let build_timestamp = if release || std::env::var_os("DRASI_EMBED_BUILD_TIMESTAMP").is_some() {
        rfc3339_utc_now()
    } else {
        "dev-build".into()
    };
    println!("cargo:rustc-env=DRASI_COMPUTATION_BUILD_TIMESTAMP={build_timestamp}");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=TARGET");
    println!("cargo:rerun-if-env-changed=PROFILE");
    println!("cargo:rerun-if-env-changed=DRASI_EMBED_GIT_SHA");
    println!("cargo:rerun-if-env-changed=DRASI_EMBED_BUILD_TIMESTAMP");
    if release || std::env::var_os("DRASI_EMBED_GIT_SHA").is_some() {
        // HEAD moves on checkout; the branch reference moves on commit.
        let head = git(&["rev-parse", "--git-path", "HEAD"]);
        let branch = git(&["symbolic-ref", "-q", "HEAD"])
            .and_then(|name| git(&["rev-parse", "--git-path", &name]));
        for path in [head, branch].into_iter().flatten() {
            if std::path::Path::new(&path).exists() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
}

fn git(arguments: &[&str]) -> Option<String> {
    let output = Command::new("git").args(arguments).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (!value.is_empty()).then_some(value)
}

/// The current time as RFC 3339 UTC with second precision, using std only.
fn rfc3339_utc_now() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    let (days, time) = (seconds / 86_400, seconds % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        time / 3_600,
        time % 3_600 / 60,
        time % 60
    )
}
