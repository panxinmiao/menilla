//! Host identity consumers use pointer equality/hash sets and lightuserdata
//! table keys (for example, the UI's saved-table cycle detector).
use benilla_mlua::{LightUserData, Lua, Value};
use std::collections::{HashMap, HashSet};

#[test]
fn rooted_object_identities_are_stable_and_type_distinct() {
    let lua = Lua::new();
    let table = lua.create_table().unwrap();
    let other = lua.create_table().unwrap();
    let function = lua.create_function(|_, ()| Ok(())).unwrap();
    let string = lua.create_string("identity").unwrap();
    lua.globals().set("identity_table", table.clone()).unwrap();
    let reloaded = lua
        .globals()
        .get::<benilla_mlua::Table>("identity_table")
        .unwrap();
    assert_eq!(table, reloaded);
    assert_eq!(table.to_pointer(), reloaded.to_pointer());
    assert_eq!(table.to_pointer(), table.clone().to_pointer());
    assert_eq!(
        string.to_pointer(),
        lua.create_string("identity").unwrap().to_pointer()
    );
    let identities = [
        table.to_pointer(),
        other.to_pointer(),
        function.to_pointer(),
        string.to_pointer(),
    ];
    assert_eq!(identities.into_iter().collect::<HashSet<_>>().len(), 4);
}

#[test]
fn full_32_bit_lightuserdata_values_round_trip_as_distinct_hashed_keys() {
    let lua = Lua::new();
    let table = lua.create_table().unwrap();
    let mut host_keys = HashMap::new();
    for (index, bits) in [0_u32, 1, 0x8000_0001, 0xffff_fffe, u32::MAX]
        .into_iter()
        .enumerate()
    {
        let key = LightUserData(bits as usize as *mut std::ffi::c_void);
        assert!(host_keys.insert(key, index).is_none());
        table
            .raw_set(Value::LightUserData(key), index as i64)
            .unwrap();
    }
    for (key, expected) in host_keys {
        assert_eq!(
            table.raw_get::<i64>(Value::LightUserData(key)).unwrap(),
            expected as i64
        );
    }
}
