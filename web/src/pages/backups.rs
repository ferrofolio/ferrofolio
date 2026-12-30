//! Backups of the server's database, for admins.

use ferrofolio_types::backup::{Backup, BackupKind, Backups};
use leptos::prelude::*;
use leptos::task::spawn_local;

use super::investments::local_date_time;
use crate::api;
use crate::problem::Problem;
use crate::ui::{
    Badge, BadgeVariant, Button, Card, CardContent, CardDescription, CardHeader, CardTitle, ErrorAlert,
    LongList, ProblemAlert,
};

const PATH: &str = "/api/v1/admin/backups";
const FIRST_ROWS: usize = 5;

fn kind_label(kind: BackupKind) -> &'static str {
    match kind {
        BackupKind::Scheduled => "Automatisch",
        BackupKind::Migration => "Vor Update",
        BackupKind::Manual => "Von Hand",
    }
}

fn size(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    let text = if mb < 10.0 {
        format!("{:.1} MB", mb.max(0.1))
    } else {
        format!("{mb:.0} MB")
    };
    text.replace('.', ",")
}

fn schedule(interval_seconds: Option<u64>, keep: u32) -> String {
    let Some(seconds) = interval_seconds else {
        return "Automatische Backups sind ausgeschaltet (FERROFOLIO_BACKUP_INTERVAL). Vor Updates, die die \
                Datenbank ändern, wird trotzdem gesichert."
            .into();
    };
    let every = match seconds {
        86_400 => "Täglich".to_owned(),
        s if s % 86_400 == 0 => format!("Alle {} Tage", s / 86_400),
        3600 => "Stündlich".to_owned(),
        s if s % 3600 == 0 => format!("Alle {} Stunden", s / 3600),
        s => format!("Alle {} Minuten", s / 60),
    };
    let kept = if keep == 1 {
        "das letzte bleibt".to_owned()
    } else {
        format!("die letzten {keep} bleiben")
    };
    format!("{every} und vor Updates, die die Datenbank ändern; {kept} erhalten.")
}

#[component]
pub fn BackupsCard() -> impl IntoView {
    let state = RwSignal::new(None::<Backups>);
    let error = RwSignal::new(None::<Problem>);
    let busy = RwSignal::new(false);
    let done = RwSignal::new(false);
    let shown = RwSignal::new(FIRST_ROWS);
    let load = move || async move {
        match api::get::<Backups>(PATH).await {
            Ok(b) => {
                let _ = state.try_set(Some(b));
            }
            Err(e) => {
                let _ = error.try_set(Some(e.into()));
            }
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
                    load().await;
                    let _ = done.try_set(true);
                }
                Err(e) => error.set(Some(e.into())),
            }
            let _ = busy.try_set(false);
        });
    };
    view! {
        <Card>
            <CardHeader>
                <CardTitle>"Backups"</CardTitle>
                <CardDescription>
                    {move || state.get().map(|s| schedule(s.interval_seconds, s.keep))}
                </CardDescription>
            </CardHeader>
            <CardContent class="grid gap-3">
                {move || state.get().and_then(|s| s.last_failure).map(|f| {
                    let problem = Problem {
                        message: format!("Das letzte Backup am {} ist fehlgeschlagen.", local_date_time(&f.at)),
                        details: Some(f.cause),
                    };
                    view! { <ProblemAlert problem /> }
                })}
                {move || state.get().map(|s| if s.backups.is_empty() {
                    view! { <p class="text-muted-foreground text-sm">"Noch kein Backup vorhanden."</p> }.into_any()
                } else {
                    view! { <LongList items=s.backups shown row=backup_row /> }.into_any()
                })}
                <ErrorAlert message=error.into() />
                <div class="flex flex-wrap items-center gap-3">
                    <Button disabled=busy on_click=Callback::new(create)>
                        {move || if busy.get() { "Wird gesichert…" } else { "Jetzt sichern" }}
                    </Button>
                    // Always on the page: screen readers miss a status that appears
                    // along with its text.
                    <span role="status" class="text-sm">
                        {move || done.get().then_some("Gesichert und geprüft.")}
                    </span>
                </div>
                <p class="text-muted-foreground text-xs">
                    "Die Backups liegen unverschlüsselt auf dem Server, im Ordner „backups“ des Datenverzeichnisses. Kopiere sie regelmäßig an einen anderen Ort. Von Hand angelegte bleiben, bis du die Datei dort löschst."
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

    #[test]
    fn sizes_read_well_from_small_to_large() {
        assert_eq!(size(20_000), "0,1 MB");
        assert_eq!(size(2_450_000), "2,5 MB");
        assert_eq!(size(431_000_000), "431 MB");
    }

    #[test]
    fn the_schedule_is_put_into_words() {
        assert!(schedule(Some(86_400), 7).starts_with("Täglich und"));
        assert!(schedule(Some(43_200), 1).contains("Alle 12 Stunden"));
        assert!(schedule(Some(43_200), 1).contains("das letzte bleibt erhalten"));
        assert!(schedule(Some(2 * 86_400), 3).contains("die letzten 3 bleiben erhalten"));
        assert!(schedule(Some(5400), 3).contains("Alle 90 Minuten"));
        assert!(schedule(None, 7).contains("ausgeschaltet"));
    }
}
