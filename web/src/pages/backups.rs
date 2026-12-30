//! Backups of the server's database, for admins.

use ferrofolio_types::auth::{Credential, CredentialKind};
use ferrofolio_types::backup::{Backup, BackupKind, Backups, RestoreRequest};
use leptos::prelude::*;
use leptos::task::spawn_local;

use super::investments::local_date_time;
use super::login::focus;
use super::settings::{CurrentPassword, CurrentPasswordField, existing_passkey, focus_later};
use crate::problem::Problem;
use crate::ui::{
    Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader,
    CardTitle, ErrorAlert, LongList, ProblemAlert,
};
use crate::{Session, api};

const PATH: &str = "/api/v1/admin/backups";
const FIRST_ROWS: usize = 5;

fn kind_label(kind: BackupKind) -> &'static str {
    match kind {
        BackupKind::Scheduled => "Automatisch",
        BackupKind::Migration => "Vor Update",
        BackupKind::Restore => "Vor Einspielen",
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
    let chosen = RwSignal::new(None::<Backup>);
    let restoring = RwSignal::new(false);
    let restored = RwSignal::new(false);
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
    let row = move |backup: Backup| {
        let label = format!("Backup vom {} einspielen", local_date_time(&backup.created_at));
        let choose = {
            let backup = backup.clone();
            move |_| {
                chosen.set(Some(backup.clone()));
                focus_later(RESTORE_FORM);
            }
        };
        view! {
            <div class="flex flex-wrap items-center justify-between gap-x-2 text-sm">
                <span>{local_date_time(&backup.created_at)}</span>
                <span class="flex items-center gap-2">
                    <span class="text-muted-foreground tabular-nums">{size(backup.size_bytes)}</span>
                    <Badge variant=BadgeVariant::Secondary>{kind_label(backup.kind)}</Badge>
                    <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm disabled=restoring on_click=Callback::new(choose)>
                        <span aria-hidden="true">"Einspielen"</span>
                        <span class="sr-only">{label}</span>
                    </Button>
                </span>
            </div>
        }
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
                <div role="status" id=RESTORED tabindex="-1" class="outline-none">
                    {move || restored.get().then(|| view! {
                        <div class="grid justify-items-start gap-3 text-sm">
                            <p>"Das Backup ist eingespielt. Alle wurden abgemeldet. Melde dich mit den Zugangsdaten von damals wieder an."</p>
                            <Button on_click=Callback::new(|_| { let _ = window().location().reload(); })>"Zur Anmeldung"</Button>
                        </div>
                    })}
                </div>
                <Show when=move || !restored.get()>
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
                    view! {
                        <div id=LIST tabindex="-1" class="grid gap-3 outline-none">
                            <LongList items=s.backups shown row />
                        </div>
                    }.into_any()
                })}
                {move || chosen.get().map(|backup| view! { <RestoreForm backup chosen busy=restoring restored /> })}
                <ErrorAlert message=error.into() />
                <div class="flex flex-wrap items-center gap-3">
                    <Button disabled=Signal::derive(move || busy.get() || restoring.get()) on_click=Callback::new(create)>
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
                </Show>
            </CardContent>
        </Card>
    }
}

const RESTORE_FORM: &str = "restore-backup";
const LIST: &str = "backup-list";
const RESTORED: &str = "backup-restored";
const RESTORE_PASSWORD: &str = "restore-password";

/// How this account can confirm a restore.
#[derive(Clone, Copy, PartialEq)]
enum Proof {
    Password,
    Passkey,
    /// Only single sign-on, which cannot be asked again.
    Neither,
}

fn proof(methods: &[CredentialKind]) -> Proof {
    if methods.contains(&CredentialKind::Password) {
        Proof::Password
    } else if methods.contains(&CredentialKind::Passkey) && !methods.contains(&CredentialKind::Oidc) {
        Proof::Passkey
    } else {
        Proof::Neither
    }
}

#[component]
fn RestoreForm(
    backup: Backup,
    chosen: RwSignal<Option<Backup>>,
    busy: RwSignal<bool>,
    restored: RwSignal<bool>,
) -> impl IntoView {
    let username = Session::get()
        .user
        .get_untracked()
        .map(|u| u.username)
        .unwrap_or_default();
    let current = CurrentPassword::new();
    let method = RwSignal::new(None::<Proof>);
    let error = RwSignal::new(None::<Problem>);
    spawn_local(async move {
        match api::get::<Vec<Credential>>("/api/v1/auth/credentials").await {
            Ok(list) => {
                let kinds: Vec<_> = list.iter().map(|c| c.kind).collect();
                let _ = method.try_set(Some(proof(&kinds)));
            }
            Err(e) => {
                let _ = error.try_set(Some(e.into()));
            }
        }
    });
    let path = format!("{PATH}/{}/restore", backup.name);
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if busy.get_untracked() {
            return;
        }
        error.set(None);
        current.refused.set(None);
        current.visible.set(false);
        busy.set(true);
        let path = path.clone();
        let with_password = method.get_untracked() == Some(Proof::Password);
        spawn_local(async move {
            let confirmation = if with_password {
                Ok(None)
            } else {
                existing_passkey().await.map(Some)
            };
            let req = match confirmation {
                Ok(confirmation) => RestoreRequest {
                    current_password: with_password.then(|| current.password.get_untracked()),
                    confirmation,
                },
                Err(problem) => {
                    let _ = busy.try_set(false);
                    let _ = error.try_set(Some(problem));
                    return;
                }
            };
            let res = api::post::<_, ()>(&path, &req).await;
            if busy.is_disposed() {
                return;
            }
            busy.set(false);
            match res {
                Ok(()) => {
                    restored.set(true);
                    focus_later(RESTORED);
                }
                Err(e) if e.is_unanswered() => error.set(Some(Problem {
                    message: "Der Server hat nicht geantwortet. Vielleicht spielt er das Backup trotzdem ein. Lade die Seite in einer Minute neu: Wenn du dann abgemeldet bist, ist es eingespielt.".into(),
                    details: e.details,
                })),
                Err(e) if e.code == "bad_credentials" => {
                    current.refused.set(req.current_password);
                    focus(RESTORE_PASSWORD);
                }
                Err(e) => error.set(Some(e.into())),
            }
        });
    };
    let date = local_date_time(&backup.created_at);
    let command = format!(
        "docker compose stop backend\ndocker compose run --rm backend backup restore {}\ndocker compose start backend",
        backup.name
    );
    view! {
        <form class="grid gap-4 rounded-lg border p-4" method="post" on:submit=submit>
            <div class="grid gap-2 text-sm">
                <p id=RESTORE_FORM tabindex="-1" class="font-medium outline-none">{format!("Backup vom {date} einspielen?")}</p>
                <p>"Alles, was seitdem eingetragen oder abgerufen wurde, wird ersetzt, für alle Nutzer. Der jetzige Stand wird vorher gesichert, sodass du ihn wieder einspielen kannst."</p>
                <p>"Danach sind alle abgemeldet. Es gelten die Konten, Passwörter und Passkeys aus dem Backup, offene Einladungen verfallen."</p>
            </div>
            {move || match method.get() {
                None => ().into_any(),
                Some(Proof::Password) => view! {
                    <input type="text" name="username" autocomplete="username" value=username.clone() readonly hidden />
                    <CurrentPasswordField id=RESTORE_PASSWORD error_id="restore-password-error" form=current readonly=busy />
                }.into_any(),
                Some(Proof::Passkey) => view! {
                    <p class="text-muted-foreground text-sm">"Zur Bestätigung fragt der Browser nach deinem Passkey."</p>
                }.into_any(),
                Some(Proof::Neither) => view! {
                    <div class="grid gap-2 text-sm">
                        <p>"Mit Single Sign-on allein lässt sich das hier nicht bestätigen. Auf dem Server geht es so:"</p>
                        <pre class="bg-muted overflow-x-auto rounded-md p-3 text-xs">{command.clone()}</pre>
                    </div>
                }.into_any(),
            }}
            <ErrorAlert message=error.into() />
            <div class="flex flex-wrap gap-2">
                <Show when=move || matches!(method.get(), Some(Proof::Password | Proof::Passkey))>
                    <Button submit=true variant=ButtonVariant::Destructive disabled=busy>
                        {move || if busy.get() { "Wird eingespielt…" } else { "Alles ersetzen" }}
                    </Button>
                </Show>
                <Button variant=ButtonVariant::Ghost disabled=busy on_click=Callback::new(move |_| {
                    chosen.set(None);
                    focus(LIST);
                })>"Abbrechen"</Button>
            </div>
        </form>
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
    fn single_sign_on_alone_confirms_nothing() {
        use CredentialKind::{Oidc, Passkey, Password};
        assert!(proof(&[Password, Oidc]) == Proof::Password);
        assert!(proof(&[Passkey]) == Proof::Passkey);
        assert!(proof(&[Passkey, Oidc]) == Proof::Neither);
        assert!(proof(&[Oidc]) == Proof::Neither);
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
