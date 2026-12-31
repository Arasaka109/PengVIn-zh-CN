use super::{App, post, s, view};
use anyhow::{Result, ensure};
use pengvin_gui::{ResearchAccess, locale::en};
use pengvin_mesh::{Action, DAY, Home, Person, Role, now};
use std::rc::Rc;

fn fingerprint(key: pengvin_mesh::iroh::PublicKey) -> String {
    let key = key.to_string();
    format!("{}…{}", &key[..8], &key[56..])
}

fn parse(text: &str) -> Result<Person> {
    ensure!(text.len() <= 2048, "Invalid public ID");
    let person: Person = serde_json::from_str(text.trim())?;
    person.check()?;
    ensure!(person.author != Home::project().root, "Already the owner");
    Ok(person)
}

impl App {
    fn research_status(&self) -> Result<()> {
        let home = Home::project();
        let ui = self.privacy();
        ui.set_research(home.enabled());
        ui.set_relay(home.relay());
        ui.set_candidate(Default::default());
        if !home.enabled() {
            ui.set_owner(false);
            ui.set_public_card(Default::default());
            ui.set_researchers(Default::default());
            return Ok(());
        }
        let me = home.person()?;
        ui.set_owner(me.author == home.root);
        ui.set_public_card(s(serde_json::to_string(&me)?));
        ui.set_fingerprint(s(fingerprint(me.author)));
        if me.author == home.root {
            let grants = home.open()?.permissions()?.active;
            let rows = grants
                .into_iter()
                .map(|(id, (_, _, g))| ResearchAccess {
                    id: s(id),
                    fingerprint: s(fingerprint(g.person.author)),
                    expires: s(crate::run::clock::date(g.until as i64)),
                })
                .collect();
            ui.set_researchers(view::model(rows));
        }
        Ok(())
    }

    fn research_result(&self, result: Result<()>) {
        let ui = self.privacy();
        let status = self.research_status();
        match result.and(status) {
            Ok(()) => ui.set_research_error(Default::default()),
            Err(error) => ui.set_research_error(s(error.to_string())),
        }
    }

    pub(super) fn connect_research(&self) {
        self.research.borrow_mut().take();
        let result = Home::project()
            .connect(|result| {
                if let Err(error) = result {
                    post(move |app| app.privacy().set_research_error(s(error.to_string())));
                }
            })
            .map(|service| {
                self.research.replace(service);
            });
        self.research_result(result);
    }

    fn change_research(&self, online: bool, relay: bool) -> Result<()> {
        let lab = self.lab();
        ensure!(
            self.app().get_free()
                && !lab.get_session().running
                && !lab.get_session().automatic
                && !lab.get_checking()
                && !lab.get_starting()
                && !self.desk.borrow().delivering
                && !self.privacy().get_busy(),
            "Finish the current activity before switching networks."
        );
        let home = Home::project();
        home.configure(online, relay)?;
        self.close_experiments();
        self.clear_studio();
        lab.set_ready(false);
        lab.set_experiments(Default::default());
        lab.set_history(Default::default());
        lab.set_active(Default::default());
        lab.set_error(Default::default());
        lab.set_blocker(Default::default());
        lab.set_unavailable_reason(Default::default());
        lab.set_receipt(Default::default());
        self.connect_research();
        self.read_diagnostics(false);
        Ok(())
    }

    fn grant_research(&self, text: &str) -> Result<()> {
        let home = Home::project();
        let db = home.open()?;
        let person = parse(text)?;
        ensure!(home.online(), "Research network is off.");
        ensure!(
            !db.permissions()?
                .active
                .values()
                .any(|(_, _, g)| g.person.author == person.author),
            "This researcher already has access."
        );
        db.grant(
            &home.key()?,
            person,
            vec![
                Role::Create,
                Role::Execute,
                Role::Telemetry,
                Role::Crashes,
                Role::Evidence,
            ],
            now() + 30 * DAY,
        )?;
        Ok(())
    }

    pub(super) fn wire_research(self: &Rc<Self>) {
        self.connect_research();
        let ui = self.privacy();
        let me = self.clone();
        ui.on_set_network(move |enabled, relay| {
            if let Err(e) = me.change_research(enabled, relay) {
                me.research_result(Err(e));
            }
        });
        let me = self.clone();
        ui.on_review_card(move |text| {
            let ui = me.privacy();
            let card = parse(text.as_str()).ok();
            ui.set_candidate(s(card
                .as_ref()
                .map(|p| fingerprint(p.author))
                .unwrap_or_default()));
            ui.set_research_error(if card.is_none() && !text.trim().is_empty() {
                s(en("Invalid public ID."))
            } else {
                Default::default()
            });
        });
        let me = self.clone();
        ui.on_grant(move |text| me.research_result(me.grant_research(&text)));
        let me = self.clone();
        ui.on_revoke(move |id| {
            me.research_result((|| {
                let home = Home::project();
                home.open()?.publish(
                    &home.key()?,
                    Action::Revoke {
                        grant: id.to_string(),
                    },
                    None,
                )?;
                Ok(())
            })())
        });
    }
}
