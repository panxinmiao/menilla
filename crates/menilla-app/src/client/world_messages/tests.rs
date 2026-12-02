use crate::client::casting_integration_tests::{lua, pump, send, setup};
use benilla_protocol::SessionEvent;

#[test]
#[ignore = "needs installed stock FrameXML, MemoryNet"]
fn installed_world_messages_reach_the_stock_frame_in_wire_order() {
    let (mut s, h, mut time) = setup();
    s.set_interface_covered(false);
    lua::<()>(
        &mut s,
        r#"
        NoticeLines = {}
        local add = UIErrorsFrame.AddMessage
        UIErrorsFrame.AddMessage = function(frame, text, r, g, b, ...)
            table.insert(NoticeLines, {text, r, g, b})
            return add(frame, text, r, g, b, unpack(arg))
        end
    "#,
    );
    for packet in [
        SessionEvent::Notification {
            text: "服务器通知 %s".into(),
        },
        SessionEvent::MountResult {
            mount: true,
            code: 1,
        },
        SessionEvent::MountResult {
            mount: true,
            code: 10,
        },
        SessionEvent::AreaTriggerMessage {
            text: "进入此副本需要更高等级".into(),
        },
        SessionEvent::MountResult {
            mount: false,
            code: 1,
        },
        SessionEvent::MountResult {
            mount: false,
            code: 3,
        },
        SessionEvent::MountResult {
            mount: false,
            code: 99,
        },
        SessionEvent::Notification {
            text: String::new(),
        },
    ] {
        send(&h, packet);
    }
    pump(&mut s, &mut time);
    lua::<()>(
        &mut s,
        r#"
        assert(table.getn(NoticeLines) == 4, "stock error frame received "..table.getn(NoticeLines).." lines")
        assert(NoticeLines[1][1] == "服务器通知 %s" and NoticeLines[1][3] < 0.2)
        assert(NoticeLines[2][1] == ERR_MOUNT_TOOFARAWAY)
        assert(NoticeLines[3][1] == "进入此副本需要更高等级" and NoticeLines[3][3] == 1 and NoticeLines[3][4] == 0)
        assert(NoticeLines[4][1] == ERR_DISMOUNT_NOTMOUNTED)
        NoticeLines = {}
    "#,
    );
    s.set_interface_covered(true);
    send(
        &h,
        SessionEvent::MountResult {
            mount: true,
            code: 9,
        },
    );
    send(
        &h,
        SessionEvent::Notification {
            text: "延后显示".into(),
        },
    );
    send(
        &h,
        SessionEvent::MountResult {
            mount: false,
            code: 2,
        },
    );
    pump(&mut s, &mut time);
    lua::<()>(
        &mut s,
        "assert(table.getn(NoticeLines) == 1 and NoticeLines[1][1] == ERR_MOUNT_FORCEDDISMOUNT)",
    );
    s.set_interface_covered(false);
    pump(&mut s, &mut time);
    lua::<()>(
        &mut s,
        r#"
        assert(table.getn(NoticeLines) == 3)
        assert(NoticeLines[2][1] == "延后显示" and NoticeLines[3][1] == ERR_DISMOUNT_NOTYOURPET)
    "#,
    );
    pump(&mut s, &mut time);
    lua::<()>(&mut s, "assert(table.getn(NoticeLines) == 3)");
}

#[test]
#[ignore = "needs installed stock FrameXML, MemoryNet"]
fn installed_player_skinned_closes_the_resurrection_offer_and_shows_its_line() {
    let (mut s, h, mut time) = setup();
    s.set_interface_covered(false);
    lua::<()>(
        &mut s,
        r#"
        SkinArgs = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("PLAYER_SKINNED")
        f:SetScript("OnEvent", function() table.insert(SkinArgs, arg1) end)
        local add = UIErrorsFrame.AddMessage
        UIErrorsFrame.AddMessage = function(frame, text, ...)
            SkinLine = text
            return add(frame, text, unpack(arg))
        end
        StaticPopup_Show("RESURRECT_NO_TIMER", "Nativeprobe")
        assert(StaticPopup_Visible("RESURRECT_NO_TIMER"))
    "#,
    );
    send(&h, SessionEvent::PlayerSkinned { free_repop: true });
    send(&h, SessionEvent::PlayerSkinned { free_repop: false });
    pump(&mut s, &mut time);
    lua::<()>(
        &mut s,
        r#"
        assert(table.getn(SkinArgs) == 2 and SkinArgs[1] == 1 and SkinArgs[2] == 0)
        assert(not StaticPopup_Visible("RESURRECT_NO_TIMER"))
        assert(SkinLine == DEATH_CORPSE_SKINNED)
    "#,
    );
}
