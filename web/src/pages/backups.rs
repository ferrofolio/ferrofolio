//! Backups of the server's database, for admins.

use ferrofolio_types::auth::{Credential, CredentialKind};
use ferrofolio_types::backup::{Backup, BackupKind, Backups, RestoreRequest};
use leptos::prelude::*;
use leptos::task::spawn_local;

use super::investments::local_date_time;
use super::login::focus;
use super::settings::{CurrentPassword, CurrentPasswordField, existing_passkey, focus_later};
use crate::format::decimal_text;
use crate::offline::{self, not_deleted};
use crate::problem::{Problem, one_line};
use crate::ui::{
    Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader,
    CardTitle, ErrorAlert, LongList, ProblemAlert,
};
use crate::{Session, api, t};

const PATH: &str = "/api/v1/admin/backups";
const FIRST_ROWS: usize = 5;

fn kind_label(kind: BackupKind) -> &'static str {
    match kind {
        BackupKind::Scheduled => t!("Automatic"),
        BackupKind::Migration => t!("Before update"),
        BackupKind::Restore => t!("Before restore"),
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
pub fn BackupsCard(restoring: RwSignal<bool>) -> impl IntoView {
    let state = RwSignal::new(None::<Backups>);
    let error = RwSignal::new(None::<Problem>);
    let busy = RwSignal::new(false);
    let done = RwSignal::new(false);
    let shown = RwSignal::new(FIRST_ROWS);
    let chosen = RwSignal::new(None::<Backup>);
    let restored = RwSignal::new(false);
    let not_forgotten = RwSignal::new(false);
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
    let row = move |backup: Backup| {
        let label = t!(
            "Restore backup of {time}",
            time = local_date_time(&backup.created_at)
        );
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
                        <span aria-hidden="true">{t!("Restore")}</span>
                        <span class="sr-only">{label}</span>
                    </Button>
                </span>
            </div>
        }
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
                <div role="status" id=RESTORED tabindex="-1" class="outline-none">
                    {move || restored.get().then(|| view! {
                        <div class="grid justify-items-start gap-3 text-sm">
                            <p>{t!("The backup has been restored. Everyone was signed out. Sign in again with the username and password or passkey from that time.")}</p>
                            {not_forgotten.get_untracked().then(|| view! { <p>{not_deleted()}</p> })}
                            <Button on_click=Callback::new(|_| { let _ = window().location().reload(); })>{t!("Go to sign-in")}</Button>
                        </div>
                    })}
                </div>
                <Show when=move || !restored.get()>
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
                    view! {
                        <div id=LIST tabindex="-1" class="grid gap-3 outline-none">
                            <LongList items=s.backups shown row />
                        </div>
                    }.into_any()
                })}
                {move || chosen.get().map(|backup| view! { <RestoreForm backup chosen busy=restoring restored not_forgotten /> })}
                <ErrorAlert message=error.into() />
                <div class="flex flex-wrap items-center gap-3">
                    <Button disabled=Signal::derive(move || busy.get() || restoring.get()) on_click=Callback::new(create)>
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
    not_forgotten: RwSignal<bool>,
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
            // What is kept offline comes from the replaced data.
            let forgotten = res.is_err() || offline::forget().await;
            if busy.is_disposed() {
                return;
            }
            busy.set(false);
            match res {
                Ok(()) => {
                    not_forgotten.set(!forgotten);
                    restored.set(true);
                    focus_later(RESTORED);
                }
                Err(e) if e.is_unanswered() => error.set(Some(Problem {
                    message: t!("The server did not answer. It may still be restoring the backup. Reload the page in a minute: if you are signed out then, it has been restored.").into(),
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
                <p id=RESTORE_FORM tabindex="-1" class="font-medium outline-none">{t!("Restore the backup of {date}?", date)}</p>
                <p>{t!("Everything entered or fetched since then is replaced, for all users. The current state is backed up first, so you can restore it again.")}</p>
                <p>{t!("Everyone is signed out afterwards. The accounts, passwords and passkeys from the backup apply, and open invitations expire.")}</p>
            </div>
            {move || match method.get() {
                None => ().into_any(),
                Some(Proof::Password) => view! {
                    <input type="text" name="username" autocomplete="username" value=username.clone() readonly hidden />
                    <CurrentPasswordField id=RESTORE_PASSWORD error_id="restore-password-error" form=current readonly=busy />
                }.into_any(),
                Some(Proof::Passkey) => view! {
                    <p class="text-muted-foreground text-sm">{t!("To confirm, the browser asks for your passkey.")}</p>
                }.into_any(),
                Some(Proof::Neither) => view! {
                    <div class="grid gap-2 text-sm">
                        <p>{t!("Single sign-on alone cannot confirm this here. On the server, it works like this:")}</p>
                        <pre class="bg-muted overflow-x-auto rounded-md p-3 text-xs">{command.clone()}</pre>
                    </div>
                }.into_any(),
            }}
            <ErrorAlert message=error.into() />
            <div class="flex flex-wrap gap-2">
                <Show when=move || matches!(method.get(), Some(Proof::Password | Proof::Passkey))>
                    <Button submit=true variant=ButtonVariant::Destructive disabled=busy>
                        {move || if busy.get() { t!("Restoring…") } else { t!("Replace everything") }}
                    </Button>
                </Show>
                <Button variant=ButtonVariant::Ghost disabled=busy on_click=Callback::new(move |_| {
                    chosen.set(None);
                    focus(LIST);
                })>{t!("Cancel")}</Button>
            </div>
        </form>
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
    fn single_sign_on_alone_confirms_nothing() {
        use CredentialKind::{Oidc, Passkey, Password};
        assert!(proof(&[Password, Oidc]) == Proof::Password);
        assert!(proof(&[Passkey]) == Proof::Passkey);
        assert!(proof(&[Passkey, Oidc]) == Proof::Neither);
        assert!(proof(&[Oidc]) == Proof::Neither);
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
