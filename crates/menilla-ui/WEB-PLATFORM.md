# Native and browser platform seams

The UI source and reference tables are unchanged from the accepted consumer node
`cd9d388783f81dc3436b973d36ee8b80f635e6d5`. Its UI algorithm baseline remains
benilla `7a403d0506fc4958f9aedb1f358d8032e3720240`; its Lua interpreter already
uses the separately accepted `03b99f4` semantics.

- Runtime Instant/SystemTime calls use `web-time`. Native targets retain the
  standard-library clock implementation; browser targets use supported clocks.
- Browser civil date/time reads JavaScript Date's local fields and offset,
  retaining the existing result shapes and shared UTC arithmetic. Native
  Unix/Windows CRT paths are unchanged; browser timezone is not a `TZ` variable.
- Optional environment-controlled profiler and census probes forward `std::env`
  on native. Browsers report those optional variables absent.
- Existing event invocation passes an explicit `None` error handler to the shared
  Lua host, as in the preceding Lua/mlua node.

Loose addon filesystem helpers retain their existing native behavior. This
provider adds no browser SavedVariables schema, storage namespace, file-reader
hook or network loader. The consumer continues to own its Worker/cache/asset
transport and profile policy. In particular, this node does not adopt the newer
`benilla-ui` crate's `web_saved` callback or civil-zone sampler.

The existing Windows census-path and local date/time test exceptions recorded at
the Lua/mlua node remain known. No test assertion or ignore marker is changed by
this relocation, and no performance improvement is claimed.
