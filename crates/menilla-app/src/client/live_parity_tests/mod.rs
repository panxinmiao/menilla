//! Additional real-realm service coverage using the isolated P8 socket harness.
use super::*;
use serde::Deserialize;
use std::ops::{Deref, DerefMut};

mod battlefield;
mod guild;
mod stable;

#[derive(Deserialize)]
struct Identity {
    username: String,
    password: String,
    auth_host: String,
    auth_port: u16,
    world_port: u16,
    mage: CharacterFixture,
    hunter: CharacterFixture,
    battleground: CharacterFixture,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct CharacterFixture {
    name: String,
    guid: u64,
}

#[derive(Clone, Deserialize)]
struct Target {
    service: String,
    entry: u32,
}

struct Realm {
    inner: LiveHarness,
    targets: Vec<Target>,
}

impl Deref for Realm {
    type Target = LiveHarness;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for Realm {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl Realm {
    fn login(
        identity: &Identity,
        character: &CharacterFixture,
        data: PathBuf,
        output: &Path,
    ) -> Result<Self> {
        ensure!(
            identity.auth_host == "127.0.0.1"
                && identity.auth_port == 37241
                && identity.world_port == 8087
                && character.guid != 0
                && character.guid != 17,
            "service parity requires a separate disposable account on the isolated realm"
        );
        ensure!(
            (1..=16).contains(&identity.username.len())
                && (1..=16).contains(&identity.password.len()),
            "fixture credentials exceed the stock client's account field width"
        );
        fs::create_dir_all(output)?;
        let profile = output.join("profile");
        let declared = policy::DeclaredIdentity::parse(&format!(
            "WOW_USER={}\nWOW_PASS={}\nWOW_CHAR={}\n",
            identity.username, identity.password, character.name
        ))
        .context("invalid declared clone identity")?;
        let mut options = NativeSessionOptions::new(data, (1024, 768));
        options.state_home = Some(profile);
        options.environment = Environment {
            credentials: Some(policy::Credentials {
                account: identity.username.clone(),
                password: identity.password.clone(),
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
        observe_live_sends();
        let now = Instant::now();
        let mut inner = LiveHarness {
            session: NativeSession::connect(options)?,
            host: HeadlessHost::default(),
            started: now,
            previous: now,
            phase: "connect".into(),
            evidence: json!({}),
            evidence_path: output.join("observed.json"),
            expected_guid: character.guid,
            vendor: 0,
            frames: 0,
            headless_cover_acks: 0,
            battleground_fixture_acks: (character.guid == identity.battleground.guid).then_some(0),
            known_quest_purchase_debts: 0,
        };
        let roster = inner.wait("real authentication and character roster", 45, |h| {
            if h.session.state != ClientState::CharSelect {
                return Ok(false);
            }
            let Some(ui) = h.session.glue.as_mut() else {
                return Ok(false);
            };
            Ok(ui.script.hosted(&mut ui.host, |s| {
                s.eval::<bool>("return GetNumCharacters()>0")
            })?)
        });
        roster.with_context(|| {
            format!(
                "client after authentication state {:?}; received {:?}",
                inner.session.state, inner.host.received
            )
        })?;
        {
            let ui = inner.session.glue.as_mut().context("character select")?;
            let name = format!("{:?}", character.name);
            ui.script.hosted(&mut ui.host, |s| {
                s.run_binding(&format!(
                    r#"
                local found
                for n=1,GetNumCharacters() do
                    if GetCharacterInfo(n)=={name} then found=n end
                end
                assert(found)
                SelectCharacter(found)
                CharSelectEnterWorldButton:Click()
            "#
                ))
            })?;
        }
        inner.wait("world and disposable character", 90, |h| {
            Ok(h.session.arrived()
                && h.session.world_ui.is_some()
                && h.session.objects().active_player() == Some(h.expected_guid))
        })?;
        ensure!(
            inner.host.received.contains_key("world_authenticated"),
            "world socket proof missing"
        );
        Ok(Self {
            inner,
            targets: identity.targets.clone(),
        })
    }

    fn eval<T: benilla_ui::mlua::FromLuaMulti>(&mut self, body: &str) -> Result<T> {
        self.inner.lua(body)
    }

    fn wait(
        &mut self,
        label: &str,
        mut ready: impl FnMut(&mut Realm) -> Result<bool>,
    ) -> Result<()> {
        self.inner.phase = label.to_owned();
        eprintln!("live: {label}");
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            self.inner.tick()?;
            if ready(self)? {
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "server/UI timeout waiting for {label}"
            );
        }
    }

    fn packet_count(&self, kind: &str) -> usize {
        self.inner.host.received.get(kind).copied().unwrap_or(0) as usize
    }

    fn gm(&mut self, command: &str) -> Result<()> {
        ensure!(
            command.starts_with('.'),
            "expected an isolated fixture command"
        );
        self.eval(&format!("SendChatMessage({command:?}, 'SAY')"))
    }

    fn interact(&mut self, entry: u32) -> Result<()> {
        ensure!(
            self.targets.iter().any(|target| target.entry == entry),
            "undeclared service NPC"
        );
        let mut guid = None;
        self.wait("service NPC within interaction range", |realm| {
            let objects = realm.session.objects();
            let Some(player) = objects
                .active_player()
                .and_then(|g| objects.object(g))
                .and_then(|p| p.pose())
            else {
                return Ok(false);
            };
            guid = objects.objects().find_map(|(guid, npc)| {
                if !npc.is_unit() || npc.fields.object_entry() != Some(entry) {
                    return None;
                }
                let distance = npc
                    .pose()?
                    .position
                    .into_iter()
                    .zip(player.position)
                    .map(|(a, b)| (a - b).powi(2))
                    .sum::<f32>();
                (distance <= 25.0).then_some(guid)
            });
            Ok(guid.is_some())
        })?;
        self.inner.vendor = guid.context("the streamed service NPC vanished before click")?;
        self.inner.click_vendor()
    }

    fn logout(&mut self) -> Result<()> {
        if self.inner.session.state != ClientState::InWorld {
            return Ok(());
        }
        self.inner.bind("Logout()")?;
        self.inner.wait("real logout", 40, |h| {
            Ok(h.host.received.contains_key("logged_out"))
        })
    }
}

fn profession(realm: &mut Realm) -> Result<Value> {
    const LINEN: u32 = 2589;
    const BOLT: u32 = 2996;
    let (tailoring, recipe, enchanting, enchant) = {
        let spells = &realm
            .session
            .catalogs
            .spells
            .as_ref()
            .context("spells")?
            .catalog;
        let name = |id| -> Result<String> {
            Ok(spells
                .get(id)
                .context("required profession spell")?
                .name
                .clone())
        };
        (name(3908)?, name(2963)?, name(7411)?, name(7418)?)
    };
    let linen_before = realm.count(LINEN);
    let bolts_before = realm.count(BOLT);
    realm.gm(".additem 2589 8")?;
    realm.wait("server-supplied linen", |h| {
        Ok(h.count(LINEN) >= linen_before + 8)
    })?;
    realm.eval::<()>(&format!("CastSpellByName({tailoring:?})"))?;
    realm.wait("stock tailoring and recipe row", |h| {
        h.eval(&format!(
            r#"
        if not TradeSkillFrame or not TradeSkillFrame:IsVisible() then return false end
        for i=1,GetNumTradeSkills() do
            local name,kind,available=GetTradeSkillInfo(i)
            if name=={recipe:?} then
                ServiceRecipe=i
                return available >= 2
            end
        end
        return false
    "#
        ))
    })?;
    realm.eval::<()>("DoTradeSkill(ServiceRecipe, 2)")?;
    realm.wait("server-created bolts and consumed linen", |h| {
        Ok(h.packet_count("bolt_spell_go") == 2
            && h.count(BOLT) == bolts_before + 2
            && h.count(LINEN) == linen_before + 4)
    })?;
    const DUST: u32 = 10940;
    const BRACERS: u32 = 6070;
    const RUNED_COPPER_ROD: u32 = 6218;
    let dust_before = realm.count(DUST);
    realm.gm(".additem 10940 2")?;
    if realm.count(BRACERS) == 0 {
        realm.gm(".additem 6070 1")?;
    }
    if realm.count(RUNED_COPPER_ROD) == 0 {
        realm.gm(".additem 6218 1")?;
    }
    realm.wait(
        "server-supplied bracers, tool and enchanting reagent",
        |h| {
            Ok(h.count(BRACERS) > 0
                && h.count(RUNED_COPPER_ROD) > 0
                && h.count(DUST) == dust_before + 2)
        },
    )?;
    realm.eval::<()>(&format!(
        "CloseTradeSkill(); CastSpellByName({enchanting:?})"
    ))?;
    realm.wait("stock enchanting and real learned recipe", |h| {
        h.eval(&format!(
            r#"
        if not CraftFrame or not CraftFrame:IsVisible() then return false end
        for i=1,GetNumCrafts() do
            if GetCraftInfo(i)=={enchant:?} and GetCraftNumReagents(i)>0 then
                ServiceEnchant=i
                return true
            end
        end
        return false
    "#
        ))
    })?;
    realm.eval::<()>("DoCraft(ServiceEnchant)")?;
    realm.wait("enchant recipe armed the real item-target cursor", |h| {
        h.eval("return SpellIsTargeting() and true or false")
    })?;
    realm.eval::<()>(
        r#"
        for bag=0,4 do
            for slot=1,GetContainerNumSlots(bag) do
                local link=GetContainerItemLink(bag,slot)
                if link and string.find(link,'item:6070:',1,true) then
                    PickupContainerItem(bag,slot)
                    return
                end
            end
        end
        error('the server did not put the bracers in a carried bag')
    "#,
    )?;
    realm.wait("server enchant on the bag bracers", |h| {
        let objects = h.session.objects();
        let changed = objects.objects().any(|(_, item)| {
            item.fields.object_entry() == Some(BRACERS)
                && item.fields.item_enchant(0).is_some_and(|id| id > 0)
        });
        Ok(changed && h.packet_count("enchant_spell_go") == 1 && h.count(DUST) == dust_before + 1)
    })?;
    Ok(
        json!({"bolt_spells": realm.packet_count("bolt_spell_go"), "bolts_created": 2,
        "linen_consumed": 4, "enchant_spell_go": 1, "enchant_descriptor_updated": true}),
    )
}

#[test]
#[ignore = "requires isolated, dedicated VMaNGOS socket fixture and MENILLA_PARITY_IDENTITY"]
fn installed_live_expanded_service_workflow() {
    let raw = std::env::var_os("MENILLA_PARITY_IDENTITY").expect("pass isolated identity");
    let output =
        PathBuf::from(std::env::var_os("MENILLA_PARITY_OUTPUT").expect("pass output path"));
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("pass installed MPQs"));
    let identity: Identity = serde_json::from_slice(&fs::read(raw).expect("read private fixture"))
        .expect("parse private fixture");
    let filter = std::env::var("MENILLA_PARITY_SERVICE").unwrap_or_default();
    let mut results = BTreeMap::new();
    let mut success = true;
    for service in ["guild", "stable", "profession", "battlefield"] {
        if !filter.is_empty() && service != filter {
            continue;
        }
        let character = match service {
            "stable" => &identity.hunter,
            "battlefield" => &identity.battleground,
            _ => &identity.mage,
        };
        let folder = output.join(service);
        let trial = (|| -> Result<Value> {
            let mut realm = Realm::login(&identity, character, data.clone(), &folder)?;
            let entry = identity
                .targets
                .iter()
                .find(|t| t.service == service)
                .map(|t| t.entry);
            let result = match service {
                "guild" => entry
                    .context("charter registrar")
                    .and_then(|id| guild::verify(&mut realm, id)),
                "stable" => entry
                    .context("stable master")
                    .and_then(|id| stable::verify(&mut realm, id)),
                "battlefield" => entry
                    .context("battlemaster")
                    .and_then(|id| battlefield::verify(&mut realm, id)),
                _ => profession(&mut realm),
            };
            let phase = realm.inner.phase.clone();
            let logout = realm.logout();
            let sent = SENT.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let evidence = json!({
                "passed": result.is_ok() && logout.is_ok(),
                "checks": result.as_ref().ok(),
                "failure": result.err().map(|e| format!("{e:#}")),
                "phase": phase,
                "logout_error": logout.err().map(|e| format!("{e:#}")),
                "actual_socket_sent_opcode_counts": sent,
                "observed_server_packets": realm.inner.host.received,
                "stable_result_codes": realm.inner.host.stable_results,
                "cast_failures": realm.inner.host.cast_failures,
                "headless_worldport_acknowledgements": realm.inner.battleground_fixture_acks,
                "headless": true
            });
            fs::write(
                folder.join("observed.json"),
                serde_json::to_vec_pretty(&evidence)?,
            )?;
            Ok(evidence)
        })();
        let evidence =
            trial.unwrap_or_else(|e| json!({"passed": false, "failure": format!("{e:#}")}));
        eprintln!("{service} {evidence}");
        success &= evidence["passed"] == true;
        results.insert(service, evidence);
    }
    assert!(!results.is_empty(), "invalid service filter");
    fs::write(
        output.join("service-result.json"),
        serde_json::to_vec_pretty(&results).unwrap(),
    )
    .unwrap();
    assert!(
        success,
        "one or more live flows were incomplete; see the result"
    );
}
