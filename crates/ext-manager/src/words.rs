macro_rules! words {
    ($($word:ident $english:literal,)*) => {
        /// Every string the manager shows. The host maps each to the user's language.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Word {
            $($word,)*
        }

        impl Word {
            /// The built-in English text.
            pub fn english(self) -> &'static str {
                match self {
                    $(Word::$word => $english,)*
                }
            }
        }
    };
}

words! {
    TabDiscover "Discover",
    TabInstalled "Installed",
    TabUpdates "Updates",
    TabProblems "Problems",
    SearchHint "Search plugins",
    InstallFromFile "Install from file",
    Refresh "Refresh catalogue",
    Install "Install",
    Uninstall "Uninstall",
    Update "Update",
    UpdateAll "Update all",
    TurnOn "Turn on",
    TurnOff "Turn off",
    Rollback "Go back to the previous version",
    OpenSettings "Open settings",
    Close "Close",
    Working "Working",
    CatalogueOffline "Can't reach the plugin catalogue",
    CatalogueFailed "The plugin catalogue could not be read",
    CatalogueSavedHours "Showing the saved catalogue, signed {n} hours ago",
    CatalogueSavedDays "Showing the saved catalogue, signed {n} days ago",
    EmptyDiscover "No plugins match",
    EmptyInstalled "No plugins installed",
    EmptyUpdates "Everything is up to date",
    EmptyProblems "No problems",
    Permissions "Permissions",
    NoPermissions "Needs no permissions",
    NotInCatalogue "Not in the catalogue",
    FullAccess "Full access (native code, no sandbox)",
    Help "Help",
    Changes "What changed",
    EnabledIn "Turned on in",
    NotEnabled "Not turned on anywhere",
    Version "Version",
    By "By",
    PreviousVersion "Previous version",
    ConsentTitle "Allow this plugin?",
    ConsentUpdateTitle "This update asks for more",
    Allow "Allow",
    Cancel "Cancel",
    TierOfficial "Official",
    TierVerified "Verified",
    TierCommunity "Community",
    TierLocal "Local file",
    RevokedWarn "Warning from the catalogue",
    RevokedBlock "Blocked by the catalogue",
    RevokedDisable "Turned off by the catalogue",
    FixUpdate "Update",
    FixReinstall "Reinstall",
    FixReview "Review permissions",
    FixDisable "Turn off",
    FixUninstall "Uninstall",
    FixRestart "Restart plugin",
    NeedsConsent "Update waiting for your approval",
    UpdateAvailable "Update available",
    NewerVersion "Newer version",
}
