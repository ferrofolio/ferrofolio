//! Backups of the server's database, for admins.

use ferrofolio_types::backup::{Backup, BackupKind, Backups};
use leptos::prelude::*;
use leptos::task::spawn_local;

use super::investments::local_date_time;
use crate::format::decimal_text;
use crate::problem::{Problem, one_line};
use crate::ui::{
    Badge, BadgeVariant, Button, Card, CardContent, CardDescription, CardHeader, CardTitle, ErrorAlert,
    LongList, ProblemAlert,
};
use crate::{api, t};

const PATH: &str = "/api/v1/admin/backups";
const FIRST_ROWS: usize = 5;

fn kind_label(kind: BackupKind) -> &'static str {
    match kind {
        BackupKind::Scheduled => t!("Automatic"),
        BackupKind::Migration => t!("Before update"),
        BackupKind::Manual => t!("Manual"),
    }
}

fn size(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    let number = if mb < 10.0 {
        format!("{:.1}", mb.max(0.1))
    } else {
        format!("{mb:.0}")
    };
    format!("{} MB", decimal_text(&number))
}

fn schedule(interval_seconds: Option<u64>, keep: u32) -> String {
    let Some(seconds) = interval_seconds else {
        return t!(
            "Automatic backups are switched off (FERROFOLIO_BACKUP_INTERVAL). Updates that change the \
             database still make one first."
        )
        .into();
    };
    let every = match seconds {
        86_400 => t!("Daily").to_owned(),
        s if s % 86_400 == 0 => t!("Every {n} days", n = s / 86_400),
        3600 => t!("Hourly").to_owned(),
        s if s % 3600 == 0 => t!("Every {n} hours", n = s / 3600),
        s => t!("Every {n} minutes", n = s / 60),
    };
    let kept = if keep == 1 {
        t!("the last one is kept").to_owned()
    } else {
        t!("the last {keep} are kept", keep)
    };
    t!(
        "{every} and before updates that change the database; {kept}.",
        every,
        kept
    )
}

/// Whether the answer to a request named this cause, so it is shown only once.
fn has_cause(problem: &Problem, cause: &str) -> bool {
    let named = problem.details.as_deref().and_then(|d| d.lines().last());
    named == Some(one_line(cause).as_str())
}

#[component]
pub fn BackupsCard() -> impl IntoView {
    let state = RwSignal::new(None::<Backups>);
    let error = RwSignal::new(None::<Problem>);
    let busy = RwSignal::new(false);
    let done = RwSignal::new(false);
    let shown = RwSignal::new(FIRST_ROWS);
    // Counts requests, so only the answer to the latest one is shown.
    let generation = RwSignal::new(0_u32);
    let load = move || async move {
        generation.update(|g| *g += 1);
        let asked = generation.get_untracked();
        let result = api::get::<Backups>(PATH).await;
        if generation.try_get_untracked() != Some(asked) {
            return;
        }
        match result {
            Ok(b) => {
                if let Some(failure) = &b.last_failure {
                    error.update(|shown| {
                        shown.take_if(|p| has_cause(p, &failure.cause));
                    });
                }
                state.set(Some(b));
            }
            Err(e) => error.update(|shown| {
                shown.get_or_insert(e.into());
            }),
        }
    };
    spawn_local(load());
    let create = move |_| {
        error.set(None);
        done.set(false);
        busy.set(true);
        spawn_local(async move {
            let res = api::post::<_, Backup>(PATH, &serde_json::json!({})).await;
            if busy.is_disposed() {
                return;
            }
            match res {
                Ok(_) => {
                    error.set(None);
                    done.set(true);
                }
                Err(e) => error.set(Some(e.into())),
            }
            busy.set(false);
            load().await;
        });
    };
    view! {
        <Card>
            <CardHeader>
                <CardTitle>{t!("Backups")}</CardTitle>
                <CardDescription>
                    {move || state.get().map(|s| schedule(s.interval_seconds, s.keep))}
                </CardDescription>
            </CardHeader>
            <CardContent class="grid gap-3">
                {move || state.get().and_then(|s| s.last_failure).map(|f| {
                    let problem = Problem {
                        message: t!("The last backup on {time} failed.", time = local_date_time(&f.at)),
                        details: Some(f.cause),
                    };
                    view! { <ProblemAlert problem /> }
                })}
                {move || state.get().map(|s| if s.backups.is_empty() {
                    view! { <p class="text-muted-foreground text-sm">{t!("No backup yet.")}</p> }.into_any()
                } else {
                    view! { <LongList items=s.backups shown row=backup_row /> }.into_any()
                })}
                <ErrorAlert message=error.into() />
                <div class="flex flex-wrap items-center gap-3">
                    <Button disabled=busy on_click=Callback::new(create)>
                        {move || if busy.get() { t!("Backing up…") } else { t!("Back up now") }}
                    </Button>
                    // Always on the page: screen readers miss a status that appears
                    // along with its text.
                    <span role="status" class="text-sm">
                        {move || done.get().then(|| t!("Backed up and checked."))}
                    </span>
                </div>
                <p class="text-muted-foreground text-xs">
                    {t!("The backups are stored unencrypted on the server, in the “backups” folder of the data directory. Copy them somewhere else regularly. Manual ones are kept until you delete the file there.")}
                </p>
            </CardContent>
        </Card>
    }
}

fn backup_row(backup: Backup) -> impl IntoView {
    view! {
        <div class="flex items-center justify-between gap-2 text-sm">
            <span>{local_date_time(&backup.created_at)}</span>
            <span class="flex items-center gap-2">
                <span class="text-muted-foreground tabular-nums">{size(backup.size_bytes)}</span>
                <Badge variant=BadgeVariant::Secondary>{kind_label(backup.kind)}</Badge>
            </span>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;

    #[test]
    fn sizes_read_well_from_small_to_large() {
        assert_eq!(size(20_000), "0.1 MB");
        assert_eq!(size(2_450_000), "2.5 MB");
        assert_eq!(size(431_000_000), "431 MB");
        Language::German.make_current();
        assert_eq!(size(2_450_000), "2,5 MB");
    }

    #[test]
    fn only_the_same_cause_counts_as_shown() {
        let problem = |details: Option<&str>| Problem {
            message: "An error occurred".into(),
            details: details.map(Into::into),
        };
        let failed = problem(Some("POST /backups: HTTP 500\ncannot write: disk full"));
        assert!(has_cause(&failed, "cannot write:\ndisk full"));
        assert!(!has_cause(&failed, "disk full"));
        assert!(!has_cause(&problem(None), "disk full"));
    }

    #[test]
    fn the_schedule_is_put_into_words() {
        assert!(schedule(Some(86_400), 7).starts_with("Daily and"));
        assert!(schedule(Some(43_200), 1).contains("Every 12 hours"));
        assert!(schedule(Some(43_200), 1).contains("the last one is kept"));
        assert!(schedule(Some(2 * 86_400), 3).contains("the last 3 are kept"));
        assert!(schedule(Some(5400), 3).contains("Every 90 minutes"));
        assert!(schedule(None, 7).contains("switched off"));
        Language::German.make_current();
        assert_eq!(
            schedule(Some(86_400), 7),
            "Täglich und vor Updates, die die Datenbank ändern; die letzten 7 bleiben erhalten."
        );
    }
}
