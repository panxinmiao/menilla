use super::*;

pub(super) fn verify(realm: &mut Realm, entry: u32) -> Result<Value> {
    let list0 = realm.packet_count("stable_list");
    let result0 = realm.packet_count("stable_result");
    let pet_spells0 = realm.packet_count("pet_spells");
    realm.interact(entry)?;
    realm.wait("stable master response", |r| {
        r.eval("return PetStableFrame:IsVisible()==1 or GossipFrame:IsVisible()==1")
    })?;
    if realm.eval::<bool>("return not PetStableFrame:IsVisible()")? {
        let selected = realm.eval::<bool>(
            r#"
            local choices={GetGossipOptions()}
            for i=1,table.getn(choices),2 do
                local label=string.lower(choices[i])
                if string.find(label,"stable",1,true) or string.find(label,"兽栏",1,true) then
                    SelectGossipOption((i+1)/2)
                    return true
                end
            end
            return false
        "#,
        )?;
        anyhow::ensure!(selected, "the stable service was absent from gossip");
    }
    realm.wait("stable rows and active hunter pet", |r| {
        r.eval(
            r#"
            local hasUI,hunter=HasPetUI()
            return PetStableFrame:IsVisible()==1 and GetNumStableSlots()==1
                and GetNumStablePets()==2 and UnitExists("pet") and hasUI and hunter
                and GetStablePetInfo(0)~=nil and GetStablePetInfo(1)~=nil
        "#,
        )
    })?;
    let (start, other, cost): (String, String, u32) = realm.eval(
        r#"
        local _,a=GetStablePetInfo(0)
        local _,b=GetStablePetInfo(1)
        return a,b,GetNextStableSlotCost()
    "#,
    )?;
    anyhow::ensure!(
        start != other && cost > 0,
        "need two named pets and a second slot for sale"
    );
    realm.eval::<()>("PetStablePurchaseButton:Click()")?;
    realm.wait("server bought and relisted second stable slot", |r| {
        Ok(r.packet_count("stable_result") >= result0 + 1
            && r.packet_count("stable_list") >= list0 + 2
            && r.eval::<bool>("return GetNumStableSlots()==2")?)
    })?;

    realm.eval::<()>("PickupStablePet(1); ClickStablePet(0)")?;
    realm.wait("server swapped both hunter pets", |r| {
        if let Some(result) = r.inner.host.stable_results.get(result0 + 1).copied() {
            let master = r.inner.session.shared.borrow().stable.npc;
            let visible = r.eval::<bool>("return PetStableFrame:IsVisible()==1")?;
            anyhow::ensure!(
                result == benilla_protocol::messages::stable_result::SUCCESS_UNSTABLE,
                "stable swap result was {result:#04x} (master {master:?}, stock pane visible {visible})"
            );
            anyhow::ensure!(
                master.is_some(),
                "stable swap success {result:#04x} arrived after master latch cleared (stock pane visible {visible})"
            );
        }
        if r.packet_count("stable_result") < result0 + 2
            || r.packet_count("stable_list") < list0 + 3
        {
            return Ok(false);
        }
        let (out, current, stabled): (bool, Option<String>, Option<String>) = r.eval(
            r#"
            local _,a=GetStablePetInfo(0)
            local _,b=GetStablePetInfo(1)
            return UnitExists("pet")~=nil,a,b
        "#,
        )?;
        Ok(out && current.as_deref() == Some(&other) && stabled.as_deref() == Some(&start))
    })?;

    realm.eval::<()>("PickupStablePet(0); ClickStablePet(2)")?;
    realm.wait("server stabled the active pet into the free slot", |r| {
        Ok(r.packet_count("stable_result") >= result0 + 3
            && r.packet_count("stable_list") >= list0 + 4
            && r.eval::<bool>(
                r#"
                return not UnitExists("pet") and not GetStablePetInfo(0)
                    and GetNumStablePets()==2
                    and GetStablePetInfo(1)~=nil and GetStablePetInfo(2)~=nil
            "#,
            )?)
    })?;

    let (_, first, _, second): (String, String, String, String) = realm.eval(
        r#"
        local a,b=GetStablePetInfo(1)
        local c,d=GetStablePetInfo(2)
        return a,b,c,d
    "#,
    )?;
    let restore = [first, second]
        .iter()
        .position(|pet| pet == &start)
        .context("original pet vanished from stable rows")?
        + 1;
    realm.eval::<()>(&format!("UnstablePet({restore})"))?;
    realm.wait("server summoned the original hunter pet", |r| {
        if r.packet_count("stable_result") < result0 + 4
            || r.packet_count("stable_list") < list0 + 5
        {
            return Ok(false);
        }
        let (out, current): (bool, Option<String>) = r.eval(
            r#"
            local _,name=GetStablePetInfo(0)
            return UnitExists("pet")~=nil,name
        "#,
        )?;
        Ok(out && current.as_deref() == Some(&start))
    })?;
    realm.eval::<()>("ClosePetStables()")?;
    anyhow::ensure!(
        realm.eval::<bool>("return not PetStableFrame:IsVisible()")?,
        "stable window stayed visible after closing"
    );
    Ok(serde_json::json!({
        "slot_cost":cost,
        "slot_count":2,
        "initial_pet":start,
        "swapped_pet":other,
        "stable_list_packets":realm.packet_count("stable_list")-list0,
        "stable_result_packets":realm.packet_count("stable_result")-result0,
        "pet_spell_packets":realm.packet_count("pet_spells")-pet_spells0,
        "restored_original_pet":true,
        "closed":true
    }))
}
