//! Opt-in real Menilla socket/MPQ/stock-Lua service workflow against the isolated P8 server.
//! No injected packets, Python protocol acceptance, movement, quest or combat automation.
use super::*;

#[path = "live_parity_tests/mod.rs"]
mod expanded;
use anyhow::{bail, ensure, Context};
use benilla_protocol::messages::opcode;
use benilla_ui::script::{ClickCall, ClickMode, ScriptCall};
use menilla_session::ClientCommand;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

static SENT: Mutex<BTreeMap<u16, u64>> = Mutex::new(BTreeMap::new());

fn observe_socket_send(opcode: u16, _body: &[u8]) {
    // Called only after the real socket write. Never examine authentication bodies.
    *SENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(opcode)
        .or_default() += 1;
}

pub(crate) fn observe_live_sends() {
    SENT.lock().unwrap_or_else(|e| e.into_inner()).clear();
    benilla_protocol::observe_sends(observe_socket_send);
}

pub(crate) fn count_live_sends(opcode: u16) -> u64 {
    SENT.lock().unwrap_or_else(|e| e.into_inner()).get(&opcode).copied().unwrap_or(0)
}

fn wire_counts() -> BTreeMap<String, u64> {
    let sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
    [
        (opcode::CMSG_AUTH_SESSION, "AUTH_SESSION"),
        (opcode::CMSG_CHAR_ENUM, "CHAR_ENUM"),
        (opcode::CMSG_PLAYER_LOGIN, "PLAYER_LOGIN"),
        (opcode::CMSG_SET_SELECTION, "SET_SELECTION"),
        (opcode::CMSG_GOSSIP_HELLO, "GOSSIP_HELLO"),
        (opcode::CMSG_LIST_INVENTORY, "LIST_INVENTORY"),
        (opcode::CMSG_BUY_ITEM, "BUY_ITEM"),
        (opcode::CMSG_SELL_ITEM, "SELL_ITEM"),
        (opcode::CMSG_BUYBACK_ITEM, "BUYBACK_ITEM"),
        (opcode::CMSG_REPAIR_ITEM, "REPAIR_ITEM"),
        (opcode::CMSG_LOGOUT_REQUEST, "LOGOUT_REQUEST"),
    ]
    .into_iter()
    .map(|(op, name)| (name.to_owned(), sent.get(&op).copied().unwrap_or(0)))
    .collect()
}

#[derive(Default)]
struct HeadlessHost {
    received: BTreeMap<&'static str, u64>,
    unexpected_world_endpoint: bool,
    stable_results: Vec<u8>,
    cast_failures: Vec<(u32, Option<u8>)>,
}
impl WorldHost for HeadlessHost {
    fn event(
        &mut self,
        event: &SessionEvent,
        _: &[ObjectNotice],
        _: bool,
        _: Option<&mut StockUi<ClientHost>>,
    ) {
        let kind = match event {
            SessionEvent::WorldAuthenticated { realm, .. } => {
                self.unexpected_world_endpoint |= realm.address != "127.0.0.1:8087";
                "world_authenticated"
            }
            SessionEvent::CharacterList { .. } => "character_list",
            SessionEvent::RealmList { failed: false, .. } => "realm_list",
            SessionEvent::LoginFailed { refusal: None, .. } => "login_transport_failure",
            SessionEvent::LoginFailed { .. } => "login_refusal",
            SessionEvent::RosterFailed { .. } => "roster_failure",
            SessionEvent::Disconnected { .. } => "disconnect",
            SessionEvent::BattlefieldList(_) => "battlefield_list",
            SessionEvent::BattlefieldStatus(_) => "battlefield_status",
            SessionEvent::PvpLogData(_) => "pvp_log_data",
            SessionEvent::BattlefieldPositions(_) => "battlefield_positions",
            SessionEvent::Worldport { map_id: 489, .. } => "bg_enter_world",
            SessionEvent::Worldport { map_id: 0, .. } => "bg_leave_world",
            SessionEvent::PetitionShowList(_) => "petition_list",
            SessionEvent::PetitionQueryResponse(_) => "petition_query",
            SessionEvent::PetitionShowSignatures(_) => "petition_signatures",
            SessionEvent::PetitionRenamed(_) => "petition_renamed",
            SessionEvent::TurnInPetitionResults { .. } => "petition_turn_in",
            SessionEvent::GuildQueryResponse(_) => "guild_query",
            SessionEvent::GuildRoster(_) => "guild_roster",
            SessionEvent::GuildInfo(_) => "guild_info",
            SessionEvent::GuildEvent(_) => "guild_event",
            SessionEvent::TabardVendorActivate(_) => "tabard_activation",
            SessionEvent::SaveGuildEmblemResult(_) => "tabard_result",
            SessionEvent::ListStabledPets { .. } => "stable_list",
            SessionEvent::StableResult { result } => {
                self.stable_results.push(*result);
                "stable_result"
            }
            SessionEvent::PetSpells(_) => "pet_spells",
            SessionEvent::CastResult { success: true, .. } => "cast_accepted",
            SessionEvent::CastResult { spell_id, success: false, reason, .. } => {
                self.cast_failures.push((*spell_id, *reason));
                "cast_refused"
            }
            SessionEvent::SpellGo { spell_id: 2963, .. } => "bolt_spell_go",
            SessionEvent::SpellGo { spell_id: 7418, .. } => "enchant_spell_go",
            SessionEvent::ItemPushResult(_) => "item_push",
            SessionEvent::Connected { .. } => "connected",
            SessionEvent::ObjectCreate { .. } => "world_create",
            SessionEvent::ItemCreate { .. } => "item_create",
            SessionEvent::ObjectValues { .. } => "object_values",
            SessionEvent::VendorInventory { .. } => "vendor_inventory",
            SessionEvent::VendorBuyResult { .. } => "vendor_buy_result",
            SessionEvent::VendorBuyFailed { .. } => "vendor_buy_failed",
            SessionEvent::VendorSellFailed { reason, .. } if *reason != 0 => "vendor_sell_failed",
            SessionEvent::GossipMenu { .. } => "gossip_menu",
            SessionEvent::LogoutResponse { .. } => "logout_response",
            SessionEvent::LoggedOut => "logged_out",
            _ => return,
        };
        *self.received.entry(kind).or_default() += 1;
    }
}

struct LiveHarness {
    session: NativeSession,
    host: HeadlessHost,
    started: Instant,
    previous: Instant,
    phase: String,
    evidence: Value,
    evidence_path: PathBuf,
    expected_guid: u64,
    vendor: u64,
    frames: u64,
    headless_cover_acks: u64,
    battleground_fixture_acks: Option<u64>,
    known_quest_purchase_debts: u64,
}
impl LiveHarness {
    fn tick(&mut self) -> Result<()> {
        if self.session.arrived() {
            // The socket fixture has no renderer to dismiss the load cover.
            // Stock chat still uses the same post-cover feed as the native window.
            self.session.set_interface_covered(false);
        }
        if self.session.entry_load_pending() {
            // NativeSession explicitly supports this headless no-cover acknowledgement.
            // It does not assert a map, render submission, body physics or GPU exists.
            self.session.entry_cover_presented();
            self.headless_cover_acks += 1;
        }
        let now = Instant::now();
        let delta = now.duration_since(self.previous);
        self.previous = now;
        let frame = self.session.pump_with_clocks(
            now.duration_since(self.started),
            delta.as_secs_f32(),
            delta,
            &mut self.host,
        )?;
        self.frames += 1;
        if let Some(count) = &mut self.battleground_fixture_acks {
            // The native client uses its scene residency gate after the cut.
            // This socket-only fixture supplies readiness for bare WSG/return
            // destinations after the same posted object-manager cut.
            for destination in frame.world_loads.iter().filter(|load| load.needs_ack) {
                ensure!(
                    matches!(destination.map_id, 489 | 0) && destination.transport_entry.is_none(),
                    "unexpected headless battleground destination"
                );
                self.session.io.commands.send(ClientCommand::WorldportAck)?;
                *count += 1;
            }
        }
        ensure!(
            frame.errors.is_empty(),
            "session errors at live phase {}",
            self.phase
        );
        ensure!(
            frame.exit != Some(PolicyExit::Failure),
            "login policy rejected the live fixture"
        );
        ensure!(
            !self.host.unexpected_world_endpoint,
            "realm selected an unexpected endpoint"
        );
        for event in frame.unbound_events {
            ensure!(
                !matches!(
                    event,
                    SessionEvent::VendorInventory { .. }
                        | SessionEvent::VendorBuyResult { .. }
                        | SessionEvent::VendorBuyFailed { .. }
                        | SessionEvent::VendorSellFailed { .. }
                        | SessionEvent::ItemCreate { .. }
                        | SessionEvent::ObjectValues { .. }
                        | SessionEvent::GossipMenu { .. }
                        | SessionEvent::LoggedOut
                ),
                "core service packet has no source owner"
            );
        }
        for action in frame.actions {
            match action {
                HostAction::Unbound(call)
                    if matches!(
                        call,
                        ScriptCall::Merchant(..)
                            | ScriptCall::UseContainerItem(..)
                            | ScriptCall::Gossip(..)
                            | ScriptCall::WorldClick(..)
                            | ScriptCall::Item(..)
                    ) =>
                {
                    bail!("core service Lua call has no source owner")
                }
                HostAction::ClickBoundary(_) => bail!("core NPC click ended at an unbound seam"),
                HostAction::Merchant(merchant_host::MerchantBoundary::Bought { .. }) => {
                    // A distinct quest-log purchase-progress obligation is not a vendor send.
                    self.known_quest_purchase_debts += 1;
                }
                _ => {}
            }
        }
        for ui in [self.session.glue.as_ref(), self.session.world_ui.as_ref()]
            .into_iter()
            .flatten()
        {
            ensure!(
                ui.errors.is_empty() && ui.script.errors().is_empty(),
                "stock UI errors at live phase {}",
                self.phase
            );
        }
        if self.session.world_ui.is_some() {
            let errors: u32 = self.lua("return P8_LIVE_UI_ERRORS or 0")?;
            ensure!(
                errors == 0,
                "stock UI displayed an error at phase {}",
                self.phase
            );
        }
        thread::sleep(Duration::from_millis(10));
        Ok(())
    }
    fn wait(
        &mut self,
        phase: &str,
        seconds: u64,
        mut ready: impl FnMut(&mut Self) -> Result<bool>,
    ) -> Result<()> {
        self.phase = phase.to_owned();
        let deadline = Instant::now() + Duration::from_secs(seconds);
        loop {
            self.tick()?;
            if ready(self)? {
                return Ok(());
            }
            ensure!(Instant::now() < deadline, "live service timeout at {phase}");
        }
    }
    fn lua<T: benilla_ui::mlua::FromLuaMulti>(&mut self, body: &str) -> Result<T> {
        let ui = self
            .session
            .world_ui
            .as_mut()
            .context("world UI is not loaded")?;
        Ok(ui.script.hosted(&mut ui.host, |script| script.eval(body))?)
    }
    fn bind(&mut self, body: &str) -> Result<()> {
        let ui = self
            .session
            .world_ui
            .as_mut()
            .context("world UI is not loaded")?;
        ui.script
            .hosted(&mut ui.host, |script| script.run_binding(body))?;
        Ok(())
    }
    fn money(&self) -> Option<u32> {
        let shared = self.session.shared.borrow();
        shared
            .objects
            .object(shared.objects.active_player()?)?
            .fields
            .player_money()
    }
    fn count(&self, entry: u32) -> u32 {
        let shared = self.session.shared.borrow();
        shared
            .objects
            .active_player()
            .and_then(|guid| shared.objects.object(guid))
            .map_or(0, |p| {
                casting_inventory::count_of(
                    &p.fields,
                    &shared.objects,
                    entry,
                    casting_inventory::InventoryScope::DEFAULT,
                )
            })
    }
    fn damaged(&self) -> Vec<(u64, u32, u32)> {
        let shared = self.session.shared.borrow();
        let Some(player) = shared
            .objects
            .active_player()
            .and_then(|g| shared.objects.object(g))
        else {
            return vec![];
        };
        (0..19)
            .filter_map(|slot| {
                let guid = player.fields.player_inv_slot(slot)?;
                let item = shared.objects.object(guid)?;
                let max = item.fields.item_max_durability()?;
                let current = item.fields.item_durability()?;
                (max > current).then_some((guid, current, max))
            })
            .collect()
    }
    fn click_vendor(&mut self) -> Result<()> {
        let vendor = self.vendor;
        let ui = self.session.world_ui.as_mut().context("world UI missing")?;
        ui.host.seat_click_context(world_input::ClickContext {
            now: self.started.elapsed().as_secs_f32(),
            frame_travel: Some([0.; 2]),
            ..Default::default()
        });
        let mut picker = |shared: &SharedState, _| {
            let target = shared.objects.object(vendor)?;
            let player = shared.objects.object(shared.objects.active_player()?)?;
            let (a, b) = (target.pose()?.position, player.pose()?.position);
            let distance = a
                .iter()
                .zip(b)
                .map(|(a, b)| (a - b) * (a - b))
                .sum::<f32>()
                .sqrt();
            Some(selection_click::ClickPick {
                unit: Some(selection::ObjectRef::of(vendor, target)),
                unit_distance: distance,
                ..Default::default()
            })
        };
        ui.script.host_out(|script| {
            ensure!(
                ui.host.click_call(
                    script,
                    &ScriptCall::WorldClick(ClickCall::Arm(ClickMode::Action)),
                    Some(&mut picker)
                ),
                "NPC arm was not handled"
            );
            ensure!(
                ui.host.click_call(
                    script,
                    &ScriptCall::WorldClick(ClickCall::Release),
                    Some(&mut picker)
                ),
                "NPC release was not handled"
            );
            Ok(())
        })
    }
    fn save_evidence(&mut self, passed: bool) -> Result<()> {
        self.evidence["passed"] = json!(passed);
        self.evidence["last_phase"] = json!(self.phase);
        self.evidence["actual_socket_opcodes"] = json!(wire_counts());
        self.evidence["received_server_families"] = json!(self.host.received);
        self.evidence["frames"] = json!(self.frames);
        self.evidence["headless_no_cover_acknowledgements"] = json!(self.headless_cover_acks);
        self.evidence["quest_purchase_progress_debts"] = json!(self.known_quest_purchase_debts);
        fs::write(
            &self.evidence_path,
            serde_json::to_vec_pretty(&self.evidence)?,
        )?;
        Ok(())
    }
}

fn workflow(h: &mut LiveHarness, character: &str) -> Result<()> {
    h.wait("real_auth_realm_and_roster", 90, |h| {
        if h.session.state != ClientState::CharSelect {
            return Ok(false);
        }
        let Some(ui) = h.session.glue.as_mut() else {
            return Ok(false);
        };
        let ready = ui.script.hosted(&mut ui.host, |s| {
            s.eval::<bool>("return GetNumCharacters() == 1")
        })?;
        if !ready {
            return Ok(false);
        }
        let row: String = ui
            .script
            .hosted(&mut ui.host, |s| s.eval("return GetCharacterInfo(1)"))?;
        ensure!(
            row == character,
            "server roster does not match the private declaration"
        );
        Ok(true)
    })?;
    {
        let ui = h
            .session
            .glue
            .as_mut()
            .context("character select VM missing")?;
        ui.script.hosted(&mut ui.host, |s| {
            s.run_binding("SelectCharacter(1);CharSelectEnterWorldButton:Click()")
        })?;
    }
    h.wait("real_world_and_canonical_objects", 90, |h| {
        let objects = h.session.objects();
        Ok(h.session.arrived()
            && h.session.world_ui.is_some()
            && objects.active_player() == Some(h.expected_guid)
            && objects.object(h.vendor).is_some())
    })?;
    ensure!(
        h.host
            .received
            .get("world_authenticated")
            .copied()
            .unwrap_or(0)
            > 0
            && h.host.received.get("character_list").copied().unwrap_or(0) > 0,
        "actual socket authentication/roster evidence missing"
    );
    h.lua::<()>("P8_LIVE_UI_ERRORS=0;P8_LIVE_EVENTS={};local f=CreateFrame('Frame');\
        for _,e in {'UI_ERROR_MESSAGE','MERCHANT_SHOW','MERCHANT_UPDATE','MERCHANT_CLOSED','PLAYER_MONEY','BAG_UPDATE','ITEM_LOCK_CHANGED','PLAYER_LOGOUT'} do f:RegisterEvent(e) end;\
        f:SetScript('OnEvent',function() P8_LIVE_EVENTS[event]=(P8_LIVE_EVENTS[event] or 0)+1;if event=='UI_ERROR_MESSAGE' then P8_LIVE_UI_ERRORS=P8_LIVE_UI_ERRORS+1 end end)")?;
    h.wait("starter_gear_and_money", 30, |h| {
        Ok(h.money().is_some_and(|m| m > 10_000) && h.damaged().len() >= 3)
    })?;
    let damaged = h.damaged();
    let initial_money = h.money().context("money descriptor missing")?;
    h.evidence["initial_money_copper"] = json!(initial_money);
    h.evidence["damaged_starter_items"] = json!(damaged);
    h.click_vendor()?;
    h.wait("source_click_real_merchant", 30, |h| {
        let s = h.session.shared.borrow();
        Ok(s.selection.guid == Some(h.vendor)
            && s.merchant.vendor == Some(h.vendor)
            && !s.merchant.items.is_empty())
    })?;
    let buyback_before: u32 = h.lua("return GetNumBuybackItems()")?;
    ensure!(
        buyback_before == 0,
        "fixture has an existing buyback history; do not overwrite it"
    );
    let mut purchase = None;
    h.wait("actual_merchant_template", 30, |h| {
        let candidates: Vec<_> = h
            .session
            .shared
            .borrow()
            .merchant
            .items
            .iter()
            .enumerate()
            .filter(|(_, row)| row.price > 0 && row.current_count != 0)
            .map(|(i, row)| (i + 1, *row))
            .collect();
        for (index, row) in candidates {
            if h.count(row.entry) != 0 {
                continue;
            }
            let cached: Option<String> = h.lua(&format!("return GetMerchantItemInfo({index})"))?;
            let saleable = {
                let shared = h.session.shared.borrow();
                shared
                    .casting_items
                    .held(row.entry)
                    .is_some_and(|t| t.sell_price > 0)
            };
            if cached.is_some() && row.buy_count > 0 && saleable {
                purchase = Some((index, row));
                return Ok(true);
            }
        }
        Ok(false)
    })?;
    let (index, row) = purchase.context("no actual merchant row selected")?;
    let before_buy = h.money().context("pre-buy money missing")?;
    let (_, lua_price, lua_bundle, lua_stock): (String, u32, u32, i32) = h.lua(&format!(
        "local n,_,p,q,a=GetMerchantItemInfo({index});return n,p,q,a"
    ))?;
    let sell_unit = {
        let shared = h.session.shared.borrow();
        shared
            .casting_items
            .held(row.entry)
            .context("chosen item template missing")?
            .sell_price
    };
    h.evidence["merchant_workflow"] = json!({"vendor_guid":h.vendor,"entry":row.entry,"wire_buy_price":row.price,"wire_bundle_count":row.buy_count,
        "wire_stock":row.current_count,"lua_buy_price":lua_price,"lua_bundle_count":lua_bundle,"lua_stock":lua_stock,
        "server_template_sell_unit":sell_unit,"money_before_buy":before_buy});
    ensure!(
        lua_price == row.price
            && lua_bundle == row.buy_count
            && lua_stock
                == if row.current_count == u32::MAX {
                    -1
                } else {
                    row.current_count as i32
                },
        "stock merchant getter differs from the actual server row"
    );
    ensure!(
        before_buy >= row.price,
        "fixture cannot afford one quoted bundle"
    );
    h.bind(&format!("BuyMerchantItem({index},1)"))?;
    ensure!(
        h.money() == Some(before_buy) && h.count(row.entry) == 0,
        "buy predicted canonical money/inventory before ingress"
    );
    h.wait("buy_server_item_and_money", 30, |h| {
        Ok(h.count(row.entry) > 0 && h.money().is_some_and(|m| m < before_buy))
    })?;
    let after_buy = h.money().context("post-buy money missing")?;
    let quantity = h.count(row.entry);
    let buy_debit = before_buy
        .checked_sub(after_buy)
        .context("buy money increased")?;
    h.evidence["merchant_workflow"]["money_after_buy"] = json!(after_buy);
    h.evidence["merchant_workflow"]["actual_buy_debit"] = json!(buy_debit);
    h.evidence["merchant_workflow"]["quantity"] = json!(quantity);
    ensure!(
        quantity == row.buy_count,
        "one BuyMerchantItem bundle delivered a different quantity than the server row"
    );
    ensure!(
        buy_debit == row.price,
        "buy charge differs from the received server quote; see merchant_workflow evidence"
    );
    let (bag, slot, purchased_guid) = {
        let s = h.session.shared.borrow();
        let p = s
            .objects
            .object(h.expected_guid)
            .context("player missing after buy")?;
        casting_inventory::walk::find_item(&p.fields, &s.objects, row.entry, Default::default())
            .context("bought item has no canonical slot")?
    };
    let (bag, slot) = item_use::carried_lua_pos(bag, slot)
        .context("bought slot cannot be addressed by stock Lua")?;
    h.bind(&format!("UseContainerItem({bag},{slot})"))?;
    ensure!(
        h.money() == Some(after_buy) && h.count(row.entry) == quantity,
        "sale predicted canonical fields before ingress"
    );
    h.wait("sell_server_buyback_and_money", 30, |h| {
        let canonical_buyback = {
            let s = h.session.shared.borrow();
            s.objects.object(h.expected_guid).is_some_and(|p| {
                (0..12).any(|i| p.fields.player_buyback_slot(i) == Some(purchased_guid))
            })
        };
        Ok(
            canonical_buyback
                && h.count(row.entry) == 0
                && h.money().is_some_and(|m| m > after_buy),
        )
    })?;
    let after_sell = h.money().context("post-sale money missing")?;
    let sale_credit = after_sell
        .checked_sub(after_buy)
        .context("sale money decreased")?;
    let expected_sale = sell_unit
        .checked_mul(quantity)
        .context("source sale total overflow")?;
    let back: u32 = h.lua("return GetNumBuybackItems()")?;
    let (_, buyback_quote, buyback_quantity): (String, u32, u32) =
        h.lua("local n,_,p,q=GetBuybackItemInfo(1);return n,p,q")?;
    let (buyback_guid, buyback_price) = {
        let shared = h.session.shared.borrow();
        let player = shared
            .objects
            .object(h.expected_guid)
            .context("buyback player missing")?;
        (0..12)
            .find_map(|i| {
                (player.fields.player_buyback_slot(i) == Some(purchased_guid)).then(|| {
                    (
                        purchased_guid,
                        player.fields.player_buyback_price(i).unwrap_or(0),
                    )
                })
            })
            .context("sold object is absent from the actual buyback grid")?
    };
    h.evidence["merchant_workflow"]["money_after_sell"] = json!(after_sell);
    h.evidence["merchant_workflow"]["actual_sale_credit"] = json!(sale_credit);
    h.evidence["merchant_workflow"]["expected_sale_from_server_template"] = json!(expected_sale);
    h.evidence["merchant_workflow"]["buyback_descriptor_guid"] = json!(buyback_guid);
    h.evidence["merchant_workflow"]["buyback_descriptor_price"] = json!(buyback_price);
    h.evidence["merchant_workflow"]["lua_buyback_quote"] = json!(buyback_quote);
    ensure!(
        sale_credit == expected_sale,
        "sale credit differs from the received template times actual stack count"
    );
    ensure!(
        buyback_quote == buyback_price
            && buyback_quote == sale_credit
            && buyback_quantity == quantity,
        "buyback getter/descriptor/actual sale credit disagree"
    );
    ensure!(
        back == 1,
        "one sale did not yield exactly one source buyback row"
    );
    h.bind("BuybackItem(1)")?;
    ensure!(
        h.money() == Some(after_sell) && h.count(row.entry) == 0,
        "buyback predicted canonical fields before ingress"
    );
    h.wait("buyback_server_item_and_money", 30, |h| {
        Ok(h.count(row.entry) == quantity && h.money().is_some_and(|m| m < after_sell))
    })?;
    let after_buyback = h.money().context("post-buyback money missing")?;
    let buyback_debit = after_sell
        .checked_sub(after_buyback)
        .context("buyback money increased")?;
    let buyback_after: u32 = h.lua("return GetNumBuybackItems()")?;
    h.evidence["merchant_workflow"]["money_after_buyback"] = json!(after_buyback);
    h.evidence["merchant_workflow"]["actual_buyback_debit"] = json!(buyback_debit);
    ensure!(
        buyback_debit == buyback_quote && after_buyback == after_buy && buyback_after == 0,
        "buyback charge did not match its actual descriptor quote or remove its row"
    );
    let repair_targets = h.damaged();
    let pricing_inputs = {
        let shared = h.session.shared.borrow();
        let player = shared
            .objects
            .object(h.expected_guid)
            .context("repair player missing")?;
        let vendor = shared
            .objects
            .object(h.vendor)
            .context("repair vendor missing")?;
        let items=shared.objects.objects().filter_map(|(guid,item)|{
            let f=&item.fields;let max=f.item_max_durability()?;let current=f.item_durability()?;
            if !f.is_item()||f.item_owner()!=Some(h.expected_guid)||max<=current{return None;}
            let entry=f.object_entry()?;let record=shared.casting_items.held(entry);
            Some(json!({"guid":guid,"entry":entry,"current":current,"max":max,"flags":f.item_flags(),"contained":f.item_contained(),
                "template":record.map(|t|json!({"level":t.item_level,"quality":t.quality,"class":t.class,"subclass":t.subclass}))}))
        }).collect::<Vec<_>>();
        json!({"vendor_flags":vendor.fields.unit_flags(),"vendor_faction_template":vendor.fields.unit_faction_template(),
            "player_current_honor_rank":player.fields.player_pvp_rank(),"source_discount":super::merchant::prices::vendor_price_discount(&shared.relations(&h.session.catalogs).get(),
                &shared.relations(&h.session.catalogs).unit_of(h.vendor,&vendor.fields),&shared.relations(&h.session.catalogs).me().context("repair player relation missing")?,&player.fields),"owned_damaged_records":items})
    };
    let (repair_quote, can_repair): (u32, bool) =
        h.lua("local n,can=GetRepairAllCost();return n,can and true or false")?;
    ensure!(
        repair_quote > 0 && can_repair,
        "source repair getter cannot price the damaged fixture"
    );
    h.evidence["merchant_workflow"]["repair_quote"] = json!(repair_quote);
    h.evidence["merchant_workflow"]["repair_pricing_inputs"] = pricing_inputs;
    h.evidence["merchant_workflow"]["repair_targets_before"] = json!(repair_targets);
    h.bind("RepairAllItems()")?;
    ensure!(
        h.money() == Some(after_buyback) && h.damaged() == repair_targets,
        "repair predicted canonical fields before ingress"
    );
    h.wait("repair_server_durability_and_money", 30, |h| {
        let repaired = {
            let shared = h.session.shared.borrow();
            repair_targets.iter().all(|(guid, _, max)| {
                shared.objects.object(*guid).is_some_and(|item| {
                    item.fields.item_durability() == Some(*max)
                        && item.fields.item_max_durability() == Some(*max)
                })
            })
        };
        Ok(repaired && h.damaged().is_empty() && h.money().is_some_and(|m| m < after_buyback))
    })?;
    let after_repair = h.money().context("post-repair money missing")?;
    let repair_debit = after_buyback
        .checked_sub(after_repair)
        .context("repair money increased")?;
    let repaired_records = {
        let shared = h.session.shared.borrow();
        repair_targets.iter().map(|(guid,before,max)|{
        let item=shared.objects.object(*guid);json!({"guid":guid,"before":before,"quoted_max":max,"after":item.and_then(|r|r.fields.item_durability()),"max_after":item.and_then(|r|r.fields.item_max_durability())})
    }).collect::<Vec<_>>()
    };
    h.evidence["merchant_workflow"]["money_after_repair"] = json!(after_repair);
    h.evidence["merchant_workflow"]["actual_server_repair_debit"] = json!(repair_debit);
    h.evidence["merchant_workflow"]["source_quote_matches_server"] =
        json!(repair_debit == repair_quote);
    h.evidence["merchant_workflow"]["repaired_original_items"] = json!(repaired_records);
    // This assertion compares the client quote with observed server money. On disagreement
    // retain both values and their real descriptor/template inputs for server-rate/rounding
    // investigation; never replace the server debit with the DBC-derived quote.
    ensure!(repair_debit==repair_quote,"actual server repair debit differs from source quote; inspect recorded pricing inputs/rates before changing either owner");
    let lua_money: u32 = h.lua("return GetMoney()")?;
    ensure!(
        lua_money == after_repair,
        "stock Lua money differs from the server descriptor"
    );
    h.bind("CloseMerchant()")?;
    ensure!(
        h.session.shared.borrow().merchant.vendor.is_none(),
        "source merchant close did not clear its real cell"
    );
    let closed: u32 = h.lua("return P8_LIVE_EVENTS.MERCHANT_CLOSED or 0")?;
    ensure!(closed > 0, "source merchant close event missing");
    h.bind("Logout()")?;
    h.wait("normal_server_logout", 60, |h| {
        Ok(h.session.state == ClientState::CharSelect
            && h.host.received.get("logged_out").copied().unwrap_or(0) > 0)
    })?;
    let sent = wire_counts();
    for name in [
        "AUTH_SESSION",
        "CHAR_ENUM",
        "PLAYER_LOGIN",
        "SET_SELECTION",
        "LIST_INVENTORY",
        "BUY_ITEM",
        "SELL_ITEM",
        "BUYBACK_ITEM",
        "REPAIR_ITEM",
        "LOGOUT_REQUEST",
    ] {
        ensure!(
            sent.get(name).copied().unwrap_or(0) > 0,
            "real socket send missing: {name}"
        );
    }
    ensure!(
        h.host
            .received
            .get("vendor_buy_failed")
            .copied()
            .unwrap_or(0)
            == 0
            && h.host
                .received
                .get("vendor_sell_failed")
                .copied()
                .unwrap_or(0)
                == 0,
        "server refused a core merchant operation"
    );
    Ok(())
}

fn private_string<'a>(identity: &'a Value, key: &str) -> Result<&'a str> {
    identity
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .context("private identity field missing")
}

/// The existing P8 fixture identity may only dial its own loopback realm.
/// Give a rendered smoke run a fresh profile without copying credentials into it.
pub(crate) fn isolated_live_client_options(
    identity_path: &Path,
    data: PathBuf,
    profile: PathBuf,
    size: (u32, u32),
) -> Result<(NativeSessionOptions, String, u64)> {
    let identity: Value = serde_json::from_slice(&fs::read(identity_path).context("read private clone identity")?)
        .context("private identity JSON")?;
    let base = identity_path.parent().and_then(Path::parent).context("clone private directory")?;
    let declaration = fs::read_to_string(base.join("client-profile/.probe-identity"))
        .context("dedicated clone identity declaration")?;
    let declared = policy::DeclaredIdentity::parse(&declaration).context("incomplete identity declaration")?;
    let user = private_string(&identity, "username")?;
    let password = private_string(&identity, "password")?;
    let character = private_string(&identity, "character")?.to_owned();
    ensure!(
        declared.user == user
            && declared.character == character
            && declaration.lines().any(|line| line.strip_prefix("WOW_PASS=") == Some(password)),
        "profile/private identity mismatch"
    );
    ensure!(
        identity["auth_host"] == "127.0.0.1"
            && identity["auth_port"] == 37241
            && identity["world_port"] == 8087,
        "fixture must use only isolated loopback endpoints"
    );
    let expected_guid = identity["character_guid"].as_u64().context("fixture character GUID missing")?;
    ensure!(expected_guid == 17, "unexpected disposable character");
    let mut options = NativeSessionOptions::new(data, size);
    options.state_home = Some(profile);
    options.environment = Environment {
        credentials: Some(policy::Credentials {
            account: user.to_owned(),
            password: password.to_owned(),
        }),
        unattended: true,
        allow_account: false,
        capture: false,
        declared: Some(declared),
    };
    options.realmlist = Realmlist::from_host(Some("127.0.0.1:37241".into()));
    options.run = RunModeRealm::new(None, true);
    for notice in GlueNotice::ALL {
        options.cvars.insert(notice.cvar().into(), "1".into());
    }
    Ok((options, character, expected_guid))
}

#[test]
#[ignore = "requires real local cloned server, installed MPQs and MENILLA_LIVE_IDENTITY; changes only its disposable fixture"]
fn installed_live_local_service_workflow() {
    let identity_path = PathBuf::from(
        std::env::var_os("MENILLA_LIVE_IDENTITY")
            .expect("MENILLA_LIVE_IDENTITY is required; missing environment is not a pass"),
    );
    let base = identity_path
        .parent()
        .and_then(Path::parent)
        .expect("identity must be in the clone private directory");
    let profile = base.join("client-profile");
    let fixture: Value = serde_json::from_slice(
        &fs::read(base.join("state/fixture.json")).expect("fixture metadata missing"),
    )
    .expect("fixture metadata JSON");
    let vendor = fixture["npc"]["protocol_guid"]
        .as_u64()
        .expect("actual vendor metadata missing");
    let data = PathBuf::from(
        std::env::var_os("MYTH_WOW_DATA")
            .expect("MYTH_WOW_DATA must name read-only installed MPQs"),
    );
    let (options, character, expected_guid) =
        isolated_live_client_options(&identity_path, data, profile, (1024, 768)).expect("isolated clone identity");
    assert_eq!(fixture["character_guid"], expected_guid, "unexpected disposable character");
    observe_live_sends();
    let session =
        NativeSession::connect(options).expect("create actual socket-backed native session");
    let now = Instant::now();
    let mut h = LiveHarness {
        session,
        host: Default::default(),
        started: now,
        previous: now,
        phase: "construct".into(),
        evidence: json!({"scope":"Real Menilla socket/stock Lua service workflow; no GPU/map-render/player acceptance", "passed":false,
            "headless":true,"injected_packets":false,"python_protocol_acceptance":false,"movement_quest_combat":false,
            "account_or_password_recorded":false,"character_guid":expected_guid,"limitations":["No render/body/GPU host",
                "Quest-log item-bought progress remains a distinct typed obligation"]}),
        evidence_path: base.parent().unwrap().join("p8-live-service-evidence.json"),
        expected_guid,
        vendor,
        frames: 0,
        headless_cover_acks: 0,
        battleground_fixture_acks: None,
        known_quest_purchase_debts: 0,
    };
    let result = workflow(&mut h, &character);
    if let Err(error) = &result {
        // Workflow errors use fixed messages and Lua/host diagnostics; neither
        // credentials nor authentication packet bodies are interpolated.
        h.evidence["failure_reason"] = json!(format!("{error:#}"));
    }
    if result.is_err() && h.session.state == ClientState::InWorld && h.session.world_ui.is_some() {
        h.evidence["failed_phase"] = json!(h.phase);
        // Best effort source logout even on failure; never send movement/combat or forge a reply.
        if h.bind("Logout()").is_ok() {
            // Existing UI error cells remain failures, but must not prevent
            // actual logout replies being pumped during failure cleanup.
            let deadline = Instant::now() + Duration::from_secs(45);
            while h.session.state == ClientState::InWorld && Instant::now() < deadline {
                let now = Instant::now();
                let dt = now.duration_since(h.previous);
                h.previous = now;
                let _ = h.session.pump_with_clocks(
                    now.duration_since(h.started),
                    dt.as_secs_f32(),
                    dt,
                    &mut h.host,
                );
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    let shutdown = h.session.shutdown();
    h.save_evidence(result.is_ok() && shutdown.is_ok())
        .expect("write sanitized live evidence");
    assert!(
        result.is_ok(),
        "real local service workflow failed; see sanitized evidence, last phase {}",
        h.phase
    );
    assert!(shutdown.is_ok(), "native session shutdown failed");
}
