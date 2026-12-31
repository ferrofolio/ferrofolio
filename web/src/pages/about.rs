//! Which build is running: the footer, the preview badge beside the logo
//! and the "Über ferrofolio" card in the settings.

use crate::t;
use ferrofolio_types::SystemInfo;
use ferrofolio_types::version::{BuildChannel, BuildInfo, LatestRelease, REPOSITORY_URL};
use leptos::prelude::*;

use crate::Session;
use crate::format::date_format;
use crate::ui::{Card, CardContent, CardDescription, CardHeader, CardTitle};

const LINK: &str = "underline decoration-current/30 underline-offset-4 hover:decoration-current";
const UPDATE: &str = "font-medium text-amber-600 dark:text-amber-400";

fn web_build() -> BuildInfo {
    BuildInfo::current()
}

fn backend() -> Option<SystemInfo> {
    Session::get().system.get_untracked().map(|(_, info)| info)
}

/// The latest release when the web UI or the backend is older than it.
fn available_update(web: &BuildInfo, system: &SystemInfo) -> Option<LatestRelease> {
    system
        .latest_release
        .clone()
        .filter(|r| web.is_outdated_by(&r.version) || system.build.is_outdated_by(&r.version))
}

fn channel_label(channel: BuildChannel) -> &'static str {
    match channel {
        BuildChannel::Release => t!("Release"),
        BuildChannel::Edge => t!("Edge"),
        BuildChannel::Preview => t!("Preview"),
        BuildChannel::Dev => t!("Development"),
    }
}

fn external(href: String, class: &'static str, text: String) -> impl IntoView {
    view! { <a href=href target="_blank" rel="noopener" class=class>{text}</a> }
}

fn build_link(build: &BuildInfo) -> AnyView {
    match build.url() {
        Some(url) => external(url, LINK, build.label()).into_any(),
        None => build.label().into_any(),
    }
}

#[component]
pub fn Footer() -> impl IntoView {
    let web = web_build();
    let update = backend().and_then(|s| available_update(&web, &s));
    view! {
        <footer class="text-muted-foreground mx-auto flex max-w-6xl flex-wrap justify-center gap-x-2 px-4 pb-6 text-xs">
            <span>"ferrofolio " {build_link(&web)}</span>
            {update.map(|r| view! {
                <span aria-hidden="true">"·"</span>
                {external(r.url, UPDATE, t!("Update to v{version} available", version = r.version))}
            })}
        </footer>
    }
}

/// "PR 26" beside the logo, so a preview is never mistaken for the real thing.
#[component]
pub fn PreviewBadge() -> impl IntoView {
    let web = web_build();
    let pr = web.pull_request.filter(|_| web.channel == BuildChannel::Preview);
    pr.map(|pr| {
        view! {
            <a
                href=format!("{REPOSITORY_URL}/pull/{pr}")
                target="_blank"
                rel="noopener"
                title=t!("Preview of a pull request")
                class="rounded-md bg-amber-500 px-1.5 py-0.5 text-xs font-semibold whitespace-nowrap text-white hover:bg-amber-600"
            >
                {format!("PR {pr}")}
            </a>
        }
    })
}

fn build_date(build: &BuildInfo) -> String {
    let Some(date) = build.date.as_deref() else {
        return "–".into();
    };
    chrono::DateTime::parse_from_rfc3339(date)
        .map(|d| {
            d.with_timezone(&chrono::Utc)
                .format(&format!("{}, %H:%M UTC", date_format()))
                .to_string()
        })
        .unwrap_or_else(|_| date.to_owned())
}

fn commit(build: &BuildInfo) -> AnyView {
    match (build.short_commit(), build.commit_url()) {
        (Some(short), Some(url)) => external(
            url,
            "font-mono underline decoration-current/30 underline-offset-4 hover:decoration-current",
            short.to_owned(),
        )
        .into_any(),
        _ => "–".into_any(),
    }
}

fn version(build: &BuildInfo) -> AnyView {
    let text = build.version_label();
    if build.channel == BuildChannel::Release {
        external(
            format!("{REPOSITORY_URL}/releases/tag/v{}", build.version),
            LINK,
            text,
        )
        .into_any()
    } else {
        text.into_any()
    }
}

fn channel(build: &BuildInfo) -> AnyView {
    match (build.channel, build.pull_request) {
        (BuildChannel::Preview, Some(pr)) => view! {
            {channel_label(BuildChannel::Preview)} " · "
            {external(format!("{REPOSITORY_URL}/pull/{pr}"), LINK, format!("PR {pr}"))}
        }
        .into_any(),
        (c, _) => channel_label(c).into_any(),
    }
}

type Cell = fn(&BuildInfo) -> AnyView;

fn same_build(a: &BuildInfo, b: &BuildInfo) -> bool {
    (&a.version, a.channel, &a.commit, a.pull_request) == (&b.version, b.channel, &b.commit, b.pull_request)
}

fn update_status(web: &BuildInfo, system: &SystemInfo) -> AnyView {
    if !system.update_check {
        return view! {
            <span class="text-muted-foreground">
                {t!("Switched off (")} <code class="text-xs">"FERROFOLIO_UPDATE_CHECK"</code> ")"
            </span>
        }
        .into_any();
    }
    match (&system.latest_release, available_update(web, system)) {
        (_, Some(r)) => external(r.url, UPDATE, t!("v{version} available", version = r.version)).into_any(),
        (Some(r), None) => view! {
            {t!("Latest version ")} {external(r.url.clone(), LINK, format!("v{}", r.version))}
        }
        .into_any(),
        (None, None) => {
            view! { <span class="text-muted-foreground">{t!("Not checked yet")}</span> }.into_any()
        }
    }
}

#[component]
pub fn AboutCard() -> impl IntoView {
    let web = web_build();
    let system = backend();
    let backend_build = system.as_ref().map(|s| s.build.clone());
    let split = backend_build.as_ref().is_some_and(|b| !same_build(&web, b));
    let mismatch = backend_build.as_ref().is_some_and(|b| !web.matches(b));
    let cells: [(&str, Cell); 4] = [
        (t!("Version"), version),
        (t!("Channel"), channel),
        (t!("Commit"), commit),
        (t!("Build date"), |b| build_date(b).into_any()),
    ];
    let rows = cells
        .into_iter()
        .map(|(label, cell)| {
            let backend_cell = backend_build.as_ref().filter(|_| split).map(cell);
            view! {
                <dt class="text-muted-foreground">{label}</dt>
                <dd>{cell(&web)}</dd>
                {backend_cell.map(|c| view! { <dd>{c}</dd> })}
            }
        })
        .collect_view();
    let updates = system.map(|s| update_status(&web, &s));
    let grid = if split {
        "grid grid-cols-[auto_1fr_1fr] gap-x-4 gap-y-2 text-sm"
    } else {
        "grid grid-cols-[auto_1fr] gap-x-4 gap-y-2 text-sm"
    };
    view! {
        <Card>
            <CardHeader>
                <CardTitle>{t!("About ferrofolio")}</CardTitle>
                <CardDescription>
                    {t!("Self-hosted finance dashboard, open source under AGPL-3.0. All versions and what changed in them are ")}
                    {external(format!("{REPOSITORY_URL}/releases"), LINK, t!("on GitHub").into())}
                    "."
                </CardDescription>
            </CardHeader>
            <CardContent>
                <dl class=grid>
                    {split.then(|| view! {
                        <span></span>
                        <dt class="text-muted-foreground font-medium">{t!("Web UI")}</dt>
                        <dt class="text-muted-foreground font-medium">{t!("Backend")}</dt>
                    })}
                    {rows}
                    {updates.map(|u| view! {
                        <dt class="text-muted-foreground">{t!("Updates")}</dt>
                        <dd class=if split { "col-span-2" } else { "" }>{u}</dd>
                    })}
                </dl>
                {mismatch.then(|| view! {
                    <p class="mt-4 text-sm text-amber-600 dark:text-amber-400">
                        {t!("The web UI and the backend come from different builds. Use the same tag for both images and update both containers.")}
                    </p>
                })}
            </CardContent>
        </Card>
    }
}
