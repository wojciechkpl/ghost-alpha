//! Rendering of systemd units and launchd plists. Pure functions; nothing is written or run here.
//! Units embed no secrets: API keys come only through `EnvironmentFile`.

use std::path::PathBuf;

use super::runner::JobSpec;

/// Absolute paths and the time zone the units are rendered for.
#[derive(Debug, Clone)]
pub struct UnitContext {
    pub exe: PathBuf,
    pub config: PathBuf,
    pub data_dir: PathBuf,
    pub timezone: String,
    /// `[jobs] lock_wait_secs`; counted into `TimeoutStartSec`.
    pub lock_wait_secs: u64,
    pub home: PathBuf,
}

pub fn service_file_name(job: &str) -> String {
    format!("ghost-alpha-{job}.service")
}

pub fn timer_file_name(job: &str) -> String {
    format!("ghost-alpha-{job}.timer")
}

pub fn plist_label(job: &str) -> String {
    format!("com.ghost-alpha.{job}")
}

pub fn plist_file_name(job: &str) -> String {
    format!("{}.plist", plist_label(job))
}

/// Quote a word for a systemd `ExecStart=` line when it needs it; `%` is doubled.
fn sd_word(s: &str) -> String {
    let s = s.replace('%', "%%");
    if s.is_empty()
        || s.chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '\\')
    {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        s
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `ghost-alpha-<job>.service`
pub fn render_service(spec: &JobSpec, ctx: &UnitContext) -> String {
    let timeout_start = spec.timeout.as_secs() + ctx.lock_wait_secs + 60;
    format!(
        "[Unit]\n\
         Description=GhostAlpha job {name}: {desc}\n\
         \n\
         [Service]\n\
         Type=oneshot\n\
         ExecStart={exe} -c {cfg} jobs run {name}\n\
         WorkingDirectory={wd}\n\
         EnvironmentFile=-%h/.config/ghost-alpha/env\n\
         Nice=10\n\
         CPUQuota=50%\n\
         IOSchedulingClass=idle\n\
         MemoryMax=2G\n\
         TimeoutStartSec={timeout_start}\n",
        name = spec.name,
        desc = spec.description.replace('%', "%%"),
        exe = sd_word(&ctx.exe.to_string_lossy()),
        cfg = sd_word(&ctx.config.to_string_lossy()),
        wd = ctx.data_dir.to_string_lossy().replace('%', "%%"),
    )
}

/// `ghost-alpha-<job>.timer`
pub fn render_timer(spec: &JobSpec, ctx: &UnitContext) -> String {
    let mut out = format!(
        "[Unit]\nDescription=GhostAlpha timer for {}\n\n[Timer]\n",
        spec.name
    );
    for s in &spec.schedules {
        out.push_str(&format!("OnCalendar={}\n", s.on_calendar(&ctx.timezone)));
    }
    out.push_str(&format!(
        "Persistent=true\nUnit={}\n\n[Install]\nWantedBy=timers.target\n",
        service_file_name(&spec.name)
    ));
    out
}

/// `com.ghost-alpha.<job>.plist`
pub fn render_plist(spec: &JobSpec, ctx: &UnitContext) -> String {
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n");
    out.push_str(&format!(
        "<!-- GhostAlpha job {}. launchd evaluates StartCalendarInterval in this Mac's local time zone; \
         the schedule is written for {}, so the Mac must be set to that zone. -->\n",
        xml_escape(&spec.name),
        xml_escape(&ctx.timezone)
    ));
    out.push_str("<plist version=\"1.0\">\n<dict>\n");
    out.push_str(&format!(
        "  <key>Label</key>\n  <string>{}</string>\n",
        xml_escape(&plist_label(&spec.name))
    ));
    out.push_str("  <key>ProgramArguments</key>\n  <array>\n");
    for a in [
        ctx.exe.to_string_lossy().into_owned(),
        "-c".to_string(),
        ctx.config.to_string_lossy().into_owned(),
        "jobs".to_string(),
        "run".to_string(),
        spec.name.clone(),
    ] {
        out.push_str(&format!("    <string>{}</string>\n", xml_escape(&a)));
    }
    out.push_str("  </array>\n");
    out.push_str(&format!(
        "  <key>WorkingDirectory</key>\n  <string>{}</string>\n",
        xml_escape(&ctx.data_dir.to_string_lossy())
    ));
    out.push_str("  <key>StartCalendarInterval</key>\n  <array>\n");
    for iv in spec.schedules.iter().flat_map(|s| s.launchd_intervals()) {
        out.push_str("    <dict>\n");
        if let Some(d) = iv.weekday {
            out.push_str(&format!(
                "      <key>Weekday</key>\n      <integer>{d}</integer>\n"
            ));
        }
        out.push_str(&format!(
            "      <key>Hour</key>\n      <integer>{}</integer>\n      <key>Minute</key>\n      <integer>{}</integer>\n",
            iv.hour, iv.minute
        ));
        out.push_str("    </dict>\n");
    }
    out.push_str("  </array>\n");
    let logs = ctx.home.join("Library").join("Logs").join("ghost-alpha");
    out.push_str(&format!(
        "  <key>StandardOutPath</key>\n  <string>{}</string>\n",
        xml_escape(
            &logs
                .join(format!("{}.out.log", spec.name))
                .to_string_lossy()
        )
    ));
    out.push_str(&format!(
        "  <key>StandardErrorPath</key>\n  <string>{}</string>\n",
        xml_escape(
            &logs
                .join(format!("{}.err.log", spec.name))
                .to_string_lossy()
        )
    ));
    out.push_str("  <key>Nice</key>\n  <integer>10</integer>\n");
    out.push_str("  <key>LowPriorityIO</key>\n  <true/>\n");
    out.push_str("</dict>\n</plist>\n");
    out
}
