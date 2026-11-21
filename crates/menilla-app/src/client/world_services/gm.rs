//! Stock HelpFrame answers, GMTicketCategory.dbc and native ticket sends.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_protocol::{messages::GmTicket, SessionEvent};
use benilla_ui::script::{
    GmSurveyTables, GmTicketCall, GmTicketIntent, ScriptValue, UiScript, UnservedSend,
};
use menilla_session::ClientCommand;

use crate::client::{host, ClientHost};

pub(in crate::client) struct TicketTables {
    categories: Vec<(u32, String)>,
    survey: GmSurveyTables,
}

impl TicketTables {
    pub(in crate::client) fn load(chain: &mut benilla_formats::Chain) -> Self {
        let categories = benilla_formats::load_gm_ticket_categories(chain)
            .map(|catalog| {
                catalog
                    .categories()
                    .iter()
                    .map(|row| (row.id, row.name.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let survey = benilla_formats::load_gm_survey(chain).map_or_else(
            |_| GmSurveyTables::default(),
            |survey| GmSurveyTables {
                id: survey.id,
                questions: survey.questions,
                texts: survey.texts,
            },
        );
        Self { categories, survey }
    }

    pub(super) fn seed(&self, script: &mut UiScript) {
        script.set_gm_ticket_categories(self.categories.clone());
        script.set_gm_survey_tables(self.survey.clone());
    }
}

impl ClientHost {
    pub(super) fn gm_ticket_here(&mut self, script: &mut UiScript, call: &GmTicketCall) {
        let GmTicketCall::Ticket(intent) = call else {
            let spell = self.shared.borrow().action_state.book.stuck_spell;
            if let Some(spell) = spell {
                self.try_cast_here(script, spell, false, true);
            }
            return;
        };
        let shared = self.shared.borrow();
        let command = match intent {
            GmTicketIntent::Ask => ClientCommand::GmTicketGet,
            GmTicketIntent::AskStatus => ClientCommand::GmTicketSystemStatus,
            GmTicketIntent::Delete => ClientCommand::GmTicketDelete,
            // VMaNGOS files 0 as Unknown and silently drops category 11 and above.
            GmTicketIntent::Write(write) if write.category <= 10 => {
                let category = write.category as u8;
                if write.is_new {
                    let pos = shared
                        .objects
                        .active_player()
                        .and_then(|guid| shared.objects.object(guid))
                        .and_then(|player| player.pose())
                        .map_or([0.; 3], |pose| pose.position);
                    ClientCommand::GmTicketCreate {
                        category,
                        map: shared.controller.borrow().map_id().unwrap_or(0),
                        pos,
                        text: write.text.clone(),
                    }
                } else {
                    ClientCommand::GmTicketUpdate {
                        category,
                        text: write.text.clone(),
                    }
                }
            }
            GmTicketIntent::Write(_) => return,
        };
        let _ = shared.commands.send(command);
    }

    pub(super) fn unserved_here(&self, send: &UnservedSend) {
        let command = match send {
            UnservedSend::SkillBuyStep { skill_id } => ClientCommand::SkillBuyStep {
                skill_id: *skill_id,
            },
            UnservedSend::LotteryQuery => ClientCommand::LotteryQuery,
            UnservedSend::BuyLotteryTicket { first, second } => ClientCommand::BuyLotteryTicket {
                first: *first,
                second: *second,
            },
            UnservedSend::GmSurveySubmit {
                survey,
                answers,
                comment,
            } => ClientCommand::GmSurveySubmit {
                survey: *survey,
                answers: answers
                    .iter()
                    .map(|a| (a.question, a.rating, a.comment.clone()))
                    .collect(),
                comment: comment.clone(),
            },
        };
        let _ = self.shared.borrow().commands.send(command);
    }

    pub(super) fn gm_packet(&mut self, mut script: Option<&mut UiScript>, event: SessionEvent) {
        let signal = match event {
            SessionEvent::GmTicket { status, ticket } => {
                if status == 0 {
                    self.gm_error(script.as_deref_mut(), "ERR_TICKET_DB_ERROR");
                }
                ("UPDATE_TICKET", ticket_args(ticket.as_deref()))
            }
            SessionEvent::GmTicketSystemStatus { status } => (
                "UPDATE_GM_STATUS",
                vec![ScriptValue::Int(i64::from(status))],
            ),
            SessionEvent::GmTicketStatusUpdate { status: 1 }
            | SessionEvent::GmTicketCreated { response: 2 | 4 }
            | SessionEvent::GmTicketUpdated { response: 2 | 4 } => {
                let mut shared = self.shared.borrow_mut();
                let reasks = &mut shared.world_services.ticket_reasks;
                *reasks = reasks.saturating_add(1);
                return;
            }
            SessionEvent::GmTicketStatusUpdate { status: 2 } => {
                ("UPDATE_TICKET", ticket_args(None))
            }
            SessionEvent::GmTicketStatusUpdate { status: 3 } => ("GMSURVEY_DISPLAY", vec![]),
            SessionEvent::GmTicketDeleted { response: 9 } => (
                "UPDATE_TICKET",
                vec![ScriptValue::Int(0), ScriptValue::Str(String::new())],
            ),
            SessionEvent::GmTicketCreated { response }
            | SessionEvent::GmTicketUpdated { response } => {
                if let Some(key) = match response {
                    1 => Some("ERR_TICKET_ALREADY_EXISTS"),
                    3 => Some("ERR_TICKET_CREATE_ERROR"),
                    5 => Some("ERR_TICKET_UPDATE_ERROR"),
                    _ => None,
                } {
                    self.gm_error(script, key);
                }
                return;
            }
            SessionEvent::GmTicketDeleted { .. } => {
                self.gm_error(script, "ERR_TICKET_DB_ERROR");
                return;
            }
            _ => return,
        };
        if let Some(script) = script {
            script.fire_event(signal.0, signal.1);
            script.signal_point(self);
        }
    }

    fn gm_error(&mut self, script: Option<&mut UiScript>, key: &'static str) {
        if let Some(script) = script {
            host::display_key(script, &self.shared, key);
            script.signal_point(self);
        }
    }
}

fn ticket_args(ticket: Option<&GmTicket>) -> Vec<ScriptValue> {
    let Some(ticket) = ticket else {
        // 0x5e450c reads two defined float words and three unused stack slots.
        return vec![
            ScriptValue::Int(0),
            ScriptValue::Str(String::new()),
            ScriptValue::Number(f64::from_bits(u64::MAX)),
            ScriptValue::Number(f64::from_bits(0xFFFF_FFFF)),
            ScriptValue::Number(0.0),
            ScriptValue::Int(0),
            ScriptValue::Int(0),
        ];
    };
    let age = if ticket.ticket_age < 0.0 {
        0.0
    } else {
        ticket.ticket_age
    };
    vec![
        ScriptValue::Int(i64::from(ticket.category)),
        ScriptValue::Str(ticket.text.clone()),
        ScriptValue::Number(f64::from(age)),
        ScriptValue::Number(f64::from(ticket.oldest_ticket_age)),
        ScriptValue::Number(f64::from(ticket.update_time)),
        ScriptValue::Int(i64::from(ticket.assigned_to_gm)),
        ScriptValue::Int(i64::from(ticket.opened_by_gm)),
    ]
}
