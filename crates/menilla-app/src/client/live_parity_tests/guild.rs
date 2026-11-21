use super::*;
use crate::client::{
    casting_inventory::walk::{find_item, ItemSearch},
    query_cache::Ask,
};
use benilla_protocol::messages::{CHARTER_ITEM_ENTRY, ITEM_FLAG_CHARTER};
use std::time::{SystemTime, UNIX_EPOCH};

fn held_charter(s: &crate::client::host::SharedState) -> Option<u64> {
    let player = s.objects.object(s.objects.active_player()?)?;
    find_item(
        &player.fields,
        &s.objects,
        CHARTER_ITEM_ENTRY,
        ItemSearch::default(),
    )
    .map(|(_, _, item)| item)
}

fn open_registrar(realm: &mut Realm, entry: u32) -> Result<()> {
    realm.eval::<()>("CloseGuildRegistrar()")?;
    let showlists = realm.packet_count("petition_list");
    realm.interact(entry)?;
    let mut selected = false;
    realm.wait("guild registrar and charter price", |r| {
        if r.packet_count("petition_list") <= showlists
            && !selected
            && r.eval::<bool>("return GossipFrame:IsVisible()==1")?
        {
            selected = r.eval::<bool>(
                r#"
                local pairs={GetGossipOptions()}
                for i=2,table.getn(pairs),2 do
                    if pairs[i]=='petition' then SelectGossipOption(i/2); return true end
                end
                return false
            "#,
            )?;
        }
        Ok(r.packet_count("petition_list") > showlists
            && r.eval::<bool>(
                "return GuildRegistrarFrame:IsVisible()==1 and GetGuildCharterCost()>0",
            )?)
    })?;
    Ok(())
}

pub(super) fn verify(realm: &mut Realm, entry: u32) -> Result<Value> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let suffix: String = (0..9)
        .map(|index| char::from(b'A' + ((now >> (index * 5)) % 26) as u8))
        .collect();
    let name = format!("Myth Charter {suffix}");
    let renamed = format!("Myth Guild {suffix}");
    anyhow::ensure!(
        !realm.eval::<bool>("return IsInGuild() and true or false")?,
        "test founder is already guilded"
    );
    open_registrar(realm, entry)?;
    let cost: u32 = realm.eval("return GetGuildCharterCost()")?;
    // The disposable role may already own the actual item bought during an
    // earlier trial. VMaNGOS refuses a second purchase while that petition exists.
    let resumed_charter = held_charter(&realm.session.shared.borrow()).is_some();
    if !resumed_charter {
        realm.eval::<()>(&format!("BuyGuildCharter({name:?})"))?;
    }
    const FIND: &str = r#"
        for bag=0,4 do
            for slot=1,GetContainerNumSlots(bag) do
                local link = GetContainerItemLink(bag,slot)
                if link and string.find(link, 'item:5863:', 1, true) then
                    return bag,slot
                end
            end
        end
        return -1,-1
    "#;
    let mut charter_flags = 0;
    realm.wait("charter bag object and server item template", |r| {
        let s = r.session.shared.borrow();
        let Some(item) = held_charter(&s) else {
            return Ok(false);
        };
        let Some(record) =
            s.casting_items
                .template(CHARTER_ITEM_ENTRY, item, Ask::New(&s.commands))
        else {
            return Ok(false);
        };
        charter_flags = record.flags;
        anyhow::ensure!(
            charter_flags & ITEM_FLAG_CHARTER != 0,
            "real charter item {item:#x} wrongly has template flags {charter_flags:#x}"
        );
        Ok(true)
    })?;
    let (bag, slot): (i32, i32) = realm.eval(FIND)?;
    let signatures = realm.packet_count("petition_signatures");
    realm.eval::<()>(&format!("UseContainerItem({bag},{slot})"))?;
    const TITLE: &str = r#"
        local kind, title = GetPetitionInfo()
        if PetitionFrame:IsVisible()==1 and kind=='charter' then return title end
    "#;
    realm.wait("charter signatures and guild name", |r| {
        Ok(r.packet_count("petition_signatures") > signatures
            && r.eval::<Option<String>>(TITLE)?
                .is_some_and(|title| !title.is_empty() && (resumed_charter || title == name)))
    })?;
    let charter_title: String = realm.eval(TITLE)?;
    let rename_packets = realm.packet_count("petition_renamed");
    realm.eval::<()>(&format!("RenamePetition({renamed:?})"))?;
    realm.wait("charter rename acknowledgement", |r| {
        Ok(r.packet_count("petition_renamed") > rename_packets
            && r.eval::<bool>(&format!(
                "local t,n=GetPetitionInfo(); return n=={renamed:?}"
            ))?)
    })?;
    realm.eval::<()>("ClosePetition()")?;
    open_registrar(realm, entry)?;
    let turnins = realm.packet_count("petition_turn_in");
    realm.eval::<()>("TurnInGuildCharter()")?;
    realm.wait("guild created and authoritative identity", |r| {
        Ok(r.packet_count("petition_turn_in") > turnins
            && r.eval::<bool>(&format!(
                "local n,rank,index=GetGuildInfo('player'); return n=={renamed:?} and index==0 and IsGuildLeader() and true or false"
            ))?)
    })?;
    let rosters = 0;
    let infos = realm.packet_count("guild_info");
    realm.eval::<()>("GuildRoster(); GuildInfo()")?;
    realm.wait("guild roster and guild information reply", |r| {
        Ok(r.packet_count("guild_roster") > rosters
            && r.packet_count("guild_info") > infos
            && r.eval::<bool>("return GetNumGuildMembers(1)>=1 and GuildControlGetNumRanks()>=5")?)
    })?;
    let events = realm.packet_count("guild_event");
    realm.eval::<()>("GuildSetMOTD('Myth parity test')")?;
    realm.wait("guild message of the day change", |r| {
        Ok(r.packet_count("guild_event") > events)
    })?;

    open_registrar(realm, entry)?;
    let tabard_opens = realm.packet_count("tabard_activation");
    realm.eval::<()>("GetTabardInfo()")?;
    realm.wait("tabard designer activated by server", |r| {
        Ok(r.packet_count("tabard_activation") > tabard_opens
            && r.eval::<bool>("return TabardFrame:IsVisible() == 1 and TabardModel:CanSaveTabardNow() and true or false")?)
    })?;
    let before = realm.packet_count("tabard_result");
    let money: u32 = realm.eval("return GetMoney()")?;
    realm.eval::<()>("TabardModel:CycleVariation(1,1); TabardModel:Save()")?;
    realm.wait("tabard save result and server coinage", |r| {
        Ok(r.packet_count("tabard_result") > before
            && r.eval::<u32>("return GetMoney()")? == money - 100_000)
    })?;
    Ok(serde_json::json!({
        "charter_cost": cost,
        "charter_item": CHARTER_ITEM_ENTRY,
        "charter_template_flags": charter_flags,
        "resumed_actual_charter": resumed_charter,
        "charter_initial_title": charter_title,
        "name": renamed,
        "founder": true,
        "guild_roster_packets": realm.packet_count("guild_roster"),
        "guild_info_packets": realm.packet_count("guild_info"),
        "tabard_save_packets": realm.packet_count("tabard_result"),
        "tabard_charge": 100_000
    }))
}
