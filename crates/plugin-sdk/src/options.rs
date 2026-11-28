use crate::wire::Param;

/// The options of a choice parameter as `(id, label, value)`, usually declared with [`options!`](crate::options!).
pub trait Options: Sized + Copy + PartialEq + 'static {
    const OPTIONS: &'static [(&'static str, &'static str, Self)];

    /// The option saved as `id`, if there is one.
    fn from_id(id: &str) -> Option<Self> {
        Self::OPTIONS.iter().find(|(option, _, _)| *option == id).map(|(_, _, value)| *value)
    }

    /// The id this option is saved as.
    fn id(self) -> &'static str {
        Self::OPTIONS.iter().find(|(_, _, value)| *value == self).map_or("", |(id, _, _)| id)
    }
}

impl Param {
    /// A choice whose options and default come from an [`Options`] enum.
    pub fn choice_of<T: Options>(id: &str, name: &str, default: T) -> Self {
        let options: Vec<(&str, &str)> = T::OPTIONS.iter().map(|(id, label, _)| (*id, *label)).collect();
        Param::choice(id, name, &options, default.id())
    }
}

/// Declares an enum for a choice parameter, each variant with the id it is saved as and its label.
///
/// A saved id that no variant has reads as the first variant.
///
/// ```
/// craft_plugin::options! { pub enum Blend { Add = ("add", "Add"), Screen = ("screen", "Screen") } }
/// use craft_plugin::Options;
/// assert_eq!((Blend::from_id("screen"), Blend::Add.id()), (Some(Blend::Screen), "add"));
/// ```
#[macro_export]
macro_rules! options {
    ($(#[$meta:meta])* $vis:vis enum $name:ident {
        $first:ident = ($first_id:literal, $first_label:literal) $(, $variant:ident = ($id:literal, $label:literal))* $(,)?
    }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        $vis enum $name {
            $first,
            $($variant,)*
        }

        impl $crate::Options for $name {
            const OPTIONS: &'static [(&'static str, &'static str, Self)] =
                &[($first_id, $first_label, $name::$first), $(($id, $label, $name::$variant)),*];
        }

        impl $crate::FromParam for $name {
            fn from_param(cx: &$crate::Cx, id: &'static str) -> Self {
                <Self as $crate::Options>::from_id(cx.text(id)).unwrap_or($name::$first)
            }
        }
    };
}
