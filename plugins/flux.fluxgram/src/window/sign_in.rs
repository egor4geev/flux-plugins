//! The Add Account dialog: the QR code for the phone's camera, or the number, the code and the
//! password.

use std::time::Instant;

use flux_plugin_api::view::*;
use flux_plugin_api::{tr, trf};

use super::{CODE, EMAIL, EMAIL_CODE, PASSWORD, PHONE, QR_LIFETIME, SIGN_IN, Window};
use crate::model::{CodeSent, Screen, SignIn, countdown, unix_now};

/// A screen of the dialog: what stands in its middle and the buttons at its foot.
#[derive(Default)]
struct Parts {
    body: Vec<Element>,
    foot: Vec<Element>,
}

impl Window {
    pub(super) fn render_dialog(&mut self) {
        // Before the service's first word: the QR code's placeholder, as a sign-in starts.
        let sign_in = self.state.sign_in.clone().unwrap_or(SignIn {
            screen: Screen::Qr {
                link: String::new(),
            },
            busy: false,
            resending: false,
            problem: None,
        });
        // The QR code's age: a new link starts the countdown again.
        match &sign_in.screen {
            Screen::Qr { link } if link.is_empty() => self.link = None,
            Screen::Qr { link } if self.link.as_ref().is_none_or(|(shown, _)| shown != link) => {
                self.link = Some((link.clone(), Instant::now()));
            }
            Screen::Qr { .. } => {}
            _ => self.link = None,
        }
        self.counting = matches!(&sign_in.screen, Screen::Code { resend: Some(_), resend_at, .. }
            if *resend_at > unix_now());
        let Parts { mut body, foot } = self.screen(&sign_in);
        if let Some(problem) = &sign_in.problem {
            let (template, value) = problem.text();
            let line = match value {
                Some(value) => trf(template, &[&value]),
                None => tr(template),
            };
            body.push(text("sign-in-error", [span(&line).tone(Tone::Error)]));
        }
        if !foot.is_empty() {
            body.push(footer("sign-in-buttons", foot));
        }
        self.put(SIGN_IN, column("sign-in-root", body));
        self.sync_tick();
    }

    fn screen(&self, sign_in: &SignIn) -> Parts {
        // Back waits for TDLib's answer; × always works.
        let back = quiet("sign-in-back", &tr("Back")).enabled(!sign_in.busy);
        let next = |label: &str| {
            button("sign-in-next", label)
                .primary()
                .busy(sign_in.busy && !sign_in.resending)
                .enabled(!sign_in.resending)
        };
        let gap = || spacer("sign-in-gap");
        match &sign_in.screen {
            Screen::NotSetUp => Parts {
                body: vec![about(&tr(
                    "FluxGram isn't set up to sign in to Telegram yet. An update of the plugin will bring it.",
                ))],
                foot: Vec::new(),
            },
            Screen::Qr { link } => self.qr_screen(link, sign_in.problem.is_some()),
            Screen::Phone => Parts {
                body: vec![
                    about(&tr("Your phone number with the country code.")),
                    self.field(PHONE, "Phone", "+7 900 000-00-00"),
                ],
                foot: vec![
                    quiet("sign-in-use-qr", &tr("Sign In with QR Code"))
                        .enabled(!sign_in.busy)
                        .into(),
                    gap(),
                    next(&tr("Next")).into(),
                ],
            },
            Screen::Code {
                phone,
                sent,
                resend,
                resend_at,
            } => {
                let mut body = vec![
                    about(&code_sent_text(*sent, phone)),
                    self.field(CODE, "Code", "•••••"),
                ];
                // Didn't get the code: another way when Telegram has one (after its countdown),
                // and the QR code, which needs no code.
                let mut other: Vec<Element> = vec![
                    quiet("sign-in-use-qr", &tr("Sign In with QR Code"))
                        .icon("icons/qr.svg")
                        .enabled(!sign_in.busy)
                        .into(),
                ];
                if let Some(next) = resend {
                    let left = resend_at.saturating_sub(unix_now());
                    let label = match left {
                        0 => resend_label(*next),
                        left => trf(resend_wait(*next), &[&countdown(left)]),
                    };
                    other.push(
                        quiet("sign-in-resend", &label)
                            .enabled(left == 0 && (!sign_in.busy || sign_in.resending))
                            .busy(sign_in.resending)
                            .into(),
                    );
                }
                body.push(note("sign-in-no-code", &tr("Didn't get the code?")));
                body.push(row("sign-in-other", other));
                Parts {
                    body,
                    foot: vec![back.into(), gap(), next(&tr("Next")).into()],
                }
            }
            Screen::Password { hint } => {
                let password = password_field(PASSWORD, self.typed(PASSWORD), None);
                let mut body = vec![
                    about(&tr("The account is protected with a password.")),
                    labelled(PASSWORD, "Password", password),
                ];
                if !hint.is_empty() {
                    body.push(note("sign-in-hint", &trf("Hint: {0}", &[hint])));
                }
                Parts {
                    body,
                    foot: vec![back.into(), gap(), next(&tr("Sign In")).into()],
                }
            }
            Screen::EmailAddress => Parts {
                body: vec![
                    about(&tr(
                        "Telegram asks for an email address to send the codes to.",
                    )),
                    self.field(EMAIL, "Email", "name@example.com"),
                ],
                foot: vec![back.into(), gap(), next(&tr("Next")).into()],
            },
            Screen::EmailCode { pattern } => Parts {
                body: vec![
                    about(&trf("The code sent to {0}.", &[pattern])),
                    self.field(EMAIL_CODE, "Code", "•••••"),
                ],
                foot: vec![back.into(), gap(), next(&tr("Next")).into()],
            },
            Screen::NoAccount => Parts {
                body: vec![about(&tr(
                    "This number has no Telegram account. Sign up in the Telegram app first, then add it here.",
                ))],
                foot: vec![back.into(), gap()],
            },
        }
    }

    fn qr_screen(&self, link: &str, problem: bool) -> Parts {
        let mut body = vec![markdown(
            "sign-in-steps",
            &tr(
                "1. Open Telegram on your phone\n2. Go to Settings → Devices → Link Desktop Device\n3. Point the camera at the code",
            ),
        )];
        // An empty link: the placeholder with a spinner, until TDLib gets the code — but not
        // under a problem, which no wait mends.
        if !link.is_empty() || !problem {
            body.push(qr("sign-in-qr", link));
        }
        if !problem {
            let age = self
                .link
                .as_ref()
                .map_or(0, |(_, at)| at.elapsed().as_secs());
            let left = QR_LIFETIME.checked_sub(age).filter(|left| *left > 0);
            let countdown = match left {
                _ if link.is_empty() => tr("Getting the code…"),
                Some(left) => trf("The code refreshes in {0} s", &[&left]),
                None => tr("Refreshing the code…"),
            };
            let line = label("sign-in-countdown", &countdown).look(Look::Note);
            body.push(row(
                "sign-in-countdown-row",
                [spacer("sign-in-left"), line, spacer("sign-in-right")],
            ));
        }
        let phone = quiet("sign-in-phone", &tr("Use Phone Number"));
        Parts {
            body,
            foot: vec![phone.into()],
        }
    }

    fn field(&self, id: &'static str, name: &str, placeholder: &str) -> Element {
        let field = text_field(id, self.typed(id), Some(placeholder));
        labelled(id, name, field)
    }

    fn typed(&self, field: &str) -> &str {
        self.typed.get(field).map_or("", String::as_str)
    }
}

/// The field under its name.
fn labelled(id: &str, name: &str, field: Element) -> Element {
    let name = text(&format!("{id}-name"), [span(&tr(name)).bold()]);
    column(&format!("{id}-column"), [name, field])
}

fn quiet(id: &str, label: &str) -> Button {
    button(id, label).look(Look::Quiet)
}

fn about(line: &str) -> Element {
    text("sign-in-about", [span(line).tone(Tone::Muted)])
}

/// Where the code went, in a line.
fn code_sent_text(sent: CodeSent, phone: &str) -> String {
    let phone = if phone.starts_with('+') {
        phone.to_string()
    } else {
        format!("+{phone}")
    };
    match sent {
        CodeSent::App => tr("We've sent the code to Telegram on your other device."),
        CodeSent::Sms => trf("We've sent the code by SMS to {0}.", &[&phone]),
        CodeSent::Call => trf("We're calling {0} to dictate the code.", &[&phone]),
        CodeSent::FlashCall | CodeSent::MissedCall => trf(
            "We're calling {0}: the code is the last digits of the calling number.",
            &[&phone],
        ),
        CodeSent::Fragment => tr("We've sent the code to your anonymous number."),
        CodeSent::Other => trf("Type the code sent to {0}.", &[&phone]),
    }
}

/// The button that asks for the code another way.
fn resend_label(next: CodeSent) -> String {
    match next {
        CodeSent::Sms => tr("Send by SMS"),
        CodeSent::Call | CodeSent::FlashCall | CodeSent::MissedCall => tr("Call Me"),
        _ => tr("Send Again"),
    }
}

/// The same button counting down: a template for `trf` with "0:58" in `{0}`.
fn resend_wait(next: CodeSent) -> &'static str {
    match next {
        CodeSent::Sms => "Send by SMS in {0}",
        CodeSent::Call | CodeSent::FlashCall | CodeSent::MissedCall => "Call Me in {0}",
        _ => "Send Again in {0}",
    }
}
