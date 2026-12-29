//! Setters for the structures a caller fills in. Those are `#[non_exhaustive]`, so a field a
//! later version adds breaks nobody; the price is that there are no literals outside this crate.

/// One chainable setter per field. `value` takes the type of the field, `text` anything that
/// becomes a `String`; `some` and `some_text` wrap it for a field that is an `Option`.
macro_rules! setters {
    ($($kind:ident $name:ident $(: $ty:ty)?),+ $(,)?) => {
        $(setters!(@ $kind $name $(: $ty)?);)+
    };
    (@ text $name:ident) => {
        #[doc = concat!("Set `", stringify!($name), "`.")]
        #[must_use]
        pub fn $name(mut self, $name: impl Into<String>) -> Self {
            self.$name = $name.into();
            self
        }
    };
    (@ some_text $name:ident) => {
        #[doc = concat!("Set `", stringify!($name), "`.")]
        #[must_use]
        pub fn $name(mut self, $name: impl Into<String>) -> Self {
            self.$name = Some($name.into());
            self
        }
    };
    (@ value $name:ident: $ty:ty) => {
        #[doc = concat!("Set `", stringify!($name), "`.")]
        #[must_use]
        pub fn $name(mut self, $name: $ty) -> Self {
            self.$name = $name;
            self
        }
    };
    (@ some $name:ident: $ty:ty) => {
        #[doc = concat!("Set `", stringify!($name), "`.")]
        #[must_use]
        pub fn $name(mut self, $name: $ty) -> Self {
            self.$name = Some($name);
            self
        }
    };
}
pub(crate) use setters;
