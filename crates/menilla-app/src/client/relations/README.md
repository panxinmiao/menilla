# Live unit relations

`relations.rs` adapts pinned `63167449` source production `target/relations.rs`; the fields of `LiveRelations` borrow canonical `ObjectWorld`, `NameCache`, actual `FactionCatalog`, `Reputations`, `GroupRoster` and the real session self GUID at the call. It owns no frame snapshot, actor transform, membership copy or reputation copy.

`LiveRelations::answer_live` answers the original `benilla_ui::script::RelationQuery`. `UnitRelations` answers `None` when a required unit is not held. `get()` supplies the same `Relations` to root-owned selection, cursor and world reads; reaction uses the internal source 0..7 scale. `held_reaction` applies the source UnitHeld scale (player=0, otherwise reaction+1, neutral=4 before our actual object); `player_reaction` applies the source reverse direction and remains zero before the active object.

`RelUnit::of(guid, &ObjectFields).with_record(fields, names)` reads the original descriptors and cached template ghost-visible flag. Controller, duel, party, forced reaction, standing/base, PvP, assist, cooperate, interaction and selectability branches keep their original order. `is_selectable`, `is_possessed_by` and `corpse_friendly` are source gates for the owning selection/picking pipeline, not an alternative target implementation.

The two input owners must preserve the original keys: reputation flags/standing use slot indexes; forced ranks use faction IDs. `GroupRoster::in_party(me, guid)` counts the active player's nonzero GUID and the source party slots. Runtime mutations and callback ordering belong to their respective packet/verb owners; this module never fabricates a received reputation or group.

All 21 original relation tests remain named; four read installed faction tables conditionally through the original formats macro. The ECS-only self identity case now checks the actual ObjectWorld create/world-load representation. Two additional hosted typed-query tests prove live cache landing, descriptor updates, release exclusion and source pre-self reaction scales. They do not claim full selection, FrameXML target behavior, GPU output, OS input, an external server or account acceptance.

Central Cargo and host integration validation are pending. See `PROVENANCE.json` for source/adapted hashes and remaining owners.
