# Stock UI host

The reusable implementation is `menilla-world/src/ui`; `menilla-app::ui` re-exports it.
The window app only supplies platform resources, input events and render composition.
Actor preview implementation is `menilla-world/src/presentation/preview.rs`.
