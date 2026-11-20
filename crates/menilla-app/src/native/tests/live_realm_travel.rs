//! Real-server travel probe for the disposable P8 administrator.
use super::*;

const BACK_DOOR: Vec3 = Vec3::new(-4858.970, 770.207, 241.805);
const INSIDE_BACK_DOOR: Vec3 = Vec3::new(-733.636, 1.86838, -249.09);

impl LiveRealm {
    fn input_binding(&mut self, body: &str) -> Result<()> {
        let ui = self
            .client
            .session
            .world_ui
            .as_mut()
            .context("world UI missing")?;
        ui.script
            .hosted(&mut ui.host, |script| script.run_binding(body))?;
        Ok(())
    }

    fn use_test_item(&mut self, entry: u32) -> Result<()> {
        let lookup = format!(
            "for s=1,(GetContainerNumSlots(0) or 0) do \
             local link=GetContainerItemLink(0,s); \
             if link and string.find(link,'item:{entry}:',1,true) then return s end end return 0"
        );
        if self.script::<u8>(&lookup)? == 0 {
            self.script::<()>(&format!("SendChatMessage('.additem {entry} 1','SAY')"))?;
            self.wait("test_item_received", 25, |this| {
                Ok(this.script::<u8>(&lookup)? != 0)
            })?;
        }
        let slot = self.script::<u8>(&lookup)?;
        let template_resolved = format!(
            "GetContainerItemCooldown(0,{slot}); \
             local name=GetItemInfo({entry}); local _,_,locked=GetContainerItemInfo(0,{slot}); \
             return name~=nil and not locked"
        );
        self.wait("real_test_item_template_ready", 25, |this| {
            this.script::<bool>(&template_resolved)
        })?;
        let (cooldown, control): (f64, bool) = self.script(&format!(
            "local _, seconds=GetContainerItemCooldown(0,{slot}); \
             return seconds or 0, HasFullControl() and true or false"
        ))?;
        self.script::<()>(
            "MenillaLastItemError=nil; local f=CreateFrame('Frame'); \
             f:RegisterEvent('UI_ERROR_MESSAGE'); \
             f:SetScript('OnEvent',function() MenillaLastItemError=arg1 end)",
        )?;
        let uses = count_live_sends(opcode::CMSG_USE_ITEM);
        self.input_binding(&format!("UseContainerItem(0,{slot})"))?;
        let sent = self.wait("real_test_item_used", 15, |this| {
            if this.script::<bool>(
                "return StaticPopup1 and StaticPopup1:IsVisible() and \
                 StaticPopup1.which=='USE_BIND' or false",
            )? {
                this.input_binding("StaticPopup1Button1:Click()")?;
            }
            Ok(count_live_sends(opcode::CMSG_USE_ITEM) == uses + 1)
        });
        if sent.is_err() {
            self.evidence["item_use_failure"] = json!({
                "entry": entry,
                "cooldown_seconds": cooldown,
                "had_full_control": control,
                "ui_error": self.script::<Option<String>>("return MenillaLastItemError")?,
            });
        }
        sent
    }

    fn choose_handbook_option(&mut self, label: &str) -> Result<bool> {
        let matching_slot = format!(
            "local options={{GetGossipOptions()}}; for i=1,table.getn(options),2 do \
             if options[i]=='{label}' then return (i+1)/2 end end return 0"
        );
        let slot = self.script::<u8>(&matching_slot)?;
        if slot == 0 {
            return Ok(false);
        }
        self.input_binding(&format!("SelectGossipOption({slot})"))?;
        Ok(true)
    }

    fn wait_for_handbook_page(&mut self, previous: u32) -> Result<()> {
        self.wait("real_handbook_gossip", 15, |this| {
            Ok(this.script::<u32>("return MenillaLiveGossipPages or 0")? > previous)
        })
    }

    fn open_gnomeregan_handbook_destination(&mut self) -> Result<()> {
        self.script::<()>(
            "MenillaLiveGossipPages=0; local f=CreateFrame('Frame'); f:RegisterEvent('GOSSIP_SHOW'); \
             f:SetScript('OnEvent',function() MenillaLiveGossipPages=MenillaLiveGossipPages+1 end)",
        )?;
        self.use_test_item(900100)?;
        self.wait_for_handbook_page(0)?;
        for label in ["地下城与团队入口", "东部王国地下城"] {
            let previous = self.script::<u32>("return MenillaLiveGossipPages")?;
            ensure!(
                self.choose_handbook_option(label)?,
                "handbook option {label} missing"
            );
            self.wait_for_handbook_page(previous)?;
        }
        for _ in 0..4 {
            if self.choose_handbook_option("诺莫瑞根 · 后门")? {
                return Ok(());
            }
            let previous = self.script::<u32>("return MenillaLiveGossipPages")?;
            ensure!(
                self.choose_handbook_option("下一页")?,
                "back-door option missing"
            );
            self.wait_for_handbook_page(previous)?;
        }
        anyhow::bail!("back-door option was not found after paginating")
    }

    fn at_destination(&self, guid: u64, destination: Vec3) -> bool {
        self.position(guid)
            .is_some_and(|pose| pose.truncate().distance(destination.truncate()) < 3.0)
    }

    pub(super) fn check_travel(&mut self, guid: u64) -> Result<()> {
        // Retain ordinary movement and prevent incidental PvE during a travel-only probe.
        self.script::<()>("SendChatMessage('.gm on','SAY')")?;
        let near_acks = count_live_sends(opcode::MSG_MOVE_TELEPORT_ACK);
        let far_acks = count_live_sends(opcode::MSG_MOVE_WORLDPORT_ACK);
        self.open_gnomeregan_handbook_destination()?;
        let selected = Instant::now();
        self.wait("gnomeregan_handbook_teleport_ack", 45, |_| {
            Ok(count_live_sends(opcode::MSG_MOVE_TELEPORT_ACK) > near_acks
                || count_live_sends(opcode::MSG_MOVE_WORLDPORT_ACK) > far_acks)
        })?;
        let acknowledged = Instant::now();
        self.wait("gnomeregan_back_door_ready", 180, |this| {
            Ok(this.at_destination(guid, BACK_DOOR) && this.ready_world(guid))
        })?;
        self.evidence["travel"]["gnomeregan_doorside"] = json!({
            "selection_to_ack_ms": (acknowledged - selected).as_millis(),
            "ack_to_ready_ms": acknowledged.elapsed().as_millis(),
            "pose": self.position(guid).map(|p| p.to_array()),
        });

        self.phase = "gnomeregan_walk_into_trigger";
        let before_walk = self.position(guid).context("missing door-side pose")?;
        let before_trigger = count_live_sends(opcode::CMSG_AREATRIGGER);
        self.walk("MOVEBACKWARD", HeldInput::MoveBackward, true)?;
        let approached = self.wait("gnomeregan_walk_into_trigger", 12, |this| {
            Ok(count_live_sends(opcode::CMSG_AREATRIGGER) > before_trigger)
        });
        if self.client.session.world_ui.is_some() {
            self.walk("MOVEBACKWARD", HeldInput::MoveBackward, false)?;
        }
        self.evidence["travel"]["gnomeregan_doorside"]["walk_start"] =
            json!(before_walk.to_array());
        self.evidence["travel"]["gnomeregan_doorside"]["walk_end"] =
            json!(self.position(guid).map(|p| p.to_array()));
        approached?;
        self.wait("gnomeregan_instance_ready", 180, |this| {
            Ok(this.at_destination(guid, INSIDE_BACK_DOOR) && this.ready_world(guid))
        })?;

        self.check_hearth(guid)
    }

    pub(super) fn check_hearth(&mut self, guid: u64) -> Result<()> {
        // Let the stock spell and inventory frames stabilize as in Benilla's
        // Hearthstone cast-cancel probe.
        let fresh_until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < fresh_until {
            self.frame()?;
        }
        let homebind: [f32; 3] = serde_json::from_str(
            &std::env::var("MENILLA_LIVE_HOMEBIND").context("fixture homebind")?,
        )?;
        let worldports = count_live_sends(opcode::MSG_MOVE_WORLDPORT_ACK);
        let requested = Instant::now();
        self.use_test_item(6948)?;
        self.wait("hearthstone_transfer_cover", 60, |this| {
            Ok(this.client.cover.active)
        })?;
        let cover_shown = Instant::now();
        self.wait("hearthstone_worldport_ack", 180, |_| {
            Ok(count_live_sends(opcode::MSG_MOVE_WORLDPORT_ACK) > worldports)
        })?;
        let acknowledged = Instant::now();
        self.wait("hearthstone_home_ready", 180, |this| {
            Ok(this.at_destination(guid, Vec3::from_array(homebind)) && this.ready_world(guid))
        })?;
        self.evidence["travel"]["hearthstone"] = json!({
            "request_to_cover_ms": (cover_shown - requested).as_millis(),
            "cover_to_client_ack_ms": (acknowledged - cover_shown).as_millis(),
            "cover_to_ready_ms": cover_shown.elapsed().as_millis(),
            "client_ack_to_ready_ms": acknowledged.elapsed().as_millis(),
            "pose": self.position(guid).map(|p| p.to_array()),
        });
        Ok(())
    }
}
