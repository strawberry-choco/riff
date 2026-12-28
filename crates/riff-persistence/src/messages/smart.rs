//! Keys for the Smart Playlists screens: the built-in listings, the custom
//! list header and bands, the rule editor, and its validation vocabulary.
//!
//! Dotted `smart.<area>.<item>`.

key_enum! {
    /// Smart Playlists keys.
    pub enum SmartKey {
        /// The Smart Playlists editor header.
        EditorTitle => "smart.editor.title",
        /// The editor's read-failure line.
        EditorReadFailed => "smart.editor.read_failed",
        /// The Back control's accessible label.
        EditorBackAria => "smart.editor.back_aria",
        /// The Back control's visible word.
        EditorBack => "smart.editor.back",
        /// The editor name field's placeholder.
        EditorNamePlaceholder => "smart.editor.name_placeholder",
        /// A smart list's match count; `count` is counted.
        @plural CountSongs => "smart.count.songs",
        /// The root rule sentence's opening words.
        EditorMatchWhere => "smart.editor.match_where",
        /// The root rule sentence's closing words.
        EditorOfFollowingTrue => "smart.editor.of_following_true",
        /// The group remove control's accessible label.
        EditorRemoveGroup => "smart.editor.remove_group",
        /// The combine control's accessible label.
        EditorCombineAria => "smart.editor.combine",
        /// The Not label and switch accessible label.
        EditorNot => "smart.editor.not",
        /// The rule remove control's accessible label.
        EditorRemoveRule => "smart.editor.remove_rule",
        /// The field chip's invitation when no field is chosen.
        EditorChooseField => "smart.editor.choose_field",
        /// The field search's placeholder and accessible label.
        EditorSearchFields => "smart.editor.search_fields",
        /// The field chip's accessible label.
        EditorFieldAria => "smart.editor.field",
        /// The comparison chip's accessible label.
        EditorComparisonAria => "smart.editor.comparison",
        /// The comparison chip's invitation when no field is chosen.
        EditorChooseComparison => "smart.editor.choose_comparison",
        /// The Boolean choice's Yes side.
        EditorYes => "smart.editor.yes",
        /// The Boolean choice's No side.
        EditorNo => "smart.editor.no",
        /// The duration hours well's hint.
        EditorHoursHint => "smart.editor.hours_hint",
        /// The duration minutes well's hint.
        EditorMinutesHint => "smart.editor.minutes_hint",
        /// The duration seconds well's hint.
        EditorSecondsHint => "smart.editor.seconds_hint",
        /// The day-window well's placeholder and accessible label.
        EditorDays => "smart.editor.days",
        /// The text-value well's placeholder and accessible label.
        EditorValuePlaceholder => "smart.editor.value",
        /// The numeric well's placeholder and accessible label.
        EditorNumberPlaceholder => "smart.editor.number_placeholder",
        /// The date chip's invitation when no date is picked.
        EditorPickDate => "smart.editor.pick_date",
        /// The date picker's Today preset.
        EditorToday => "smart.editor.today",
        /// The date picker's accessible label.
        EditorDateTimeAria => "smart.editor.date_time",
        /// The yes/no select's accessible label.
        EditorValueAria => "smart.editor.value_aria",
        /// The library-value picker's accessible label.
        EditorChooseLibraryValue => "smart.editor.choose_library_value",
        /// The library-value picker chip's invitation.
        EditorChoose => "smart.editor.choose",
        /// The unreadable-row remove control's accessible label.
        EditorRemoveUnreadable => "smart.editor.remove_unreadable",
        /// The Add rule control's accessible label.
        EditorAddRuleAria => "smart.editor.add_rule_aria",
        /// The Add rule control's visible text.
        EditorAddRule => "smart.editor.add_rule",
        /// The Add group control's accessible label.
        EditorAddGroupAria => "smart.editor.add_group_aria",
        /// The Add group control's visible text.
        EditorAddGroup => "smart.editor.add_group",
        /// The Move up control's accessible label.
        EditorMoveUp => "smart.editor.move_up",
        /// The Move down control's accessible label.
        EditorMoveDown => "smart.editor.move_down",
        /// The Save control's accessible label.
        EditorSaveAria => "smart.editor.save_aria",
        /// The Cancel control's accessible label.
        EditorCancelAria => "smart.editor.cancel_aria",
        /// The discard band's question.
        EditorDiscardQuestion => "smart.editor.discard_question",
        /// The discard button's visible word.
        EditorDiscard => "smart.editor.discard",

        /// The comparison word "is".
        ComparisonIs => "smart.comparison.is",
        /// The comparison word "contains".
        ComparisonContains => "smart.comparison.contains",
        /// The comparison phrase "is greater than".
        ComparisonGreaterThan => "smart.comparison.greater_than",
        /// The comparison phrase "is less than".
        ComparisonLessThan => "smart.comparison.less_than",
        /// The comparison phrase "is equal to".
        ComparisonEqualTo => "smart.comparison.equal_to",
        /// The comparison phrase "in the last".
        ComparisonInLast => "smart.comparison.in_last",
        /// The comparison phrase "is before".
        ComparisonBefore => "smart.comparison.before",
        /// The comparison phrase "is after".
        ComparisonAfter => "smart.comparison.after",
        /// The comparison phrase "is missing".
        ComparisonIsMissing => "smart.comparison.is_missing",
        /// The comparison phrase "is not missing".
        ComparisonIsNotMissing => "smart.comparison.is_not_missing",

        /// The combine word "all".
        CombineAll => "smart.combine.all",
        /// The combine word "any".
        CombineAny => "smart.combine.any",
        /// The combine phrase "all of the following are true".
        CombinePhraseAll => "smart.combine.phrase_all",
        /// The combine phrase "any of the following are true".
        CombinePhraseAny => "smart.combine.phrase_any",

        /// The unreadable row's own words.
        RulesUnreadableRowWords => "smart.rules.unreadable_row",
        /// The save-blocking reason an unreadable row carries.
        RulesUnreadableBlockReason => "smart.rules.unreadable_block",
        /// The validation reason for a blank value.
        RulesNeedsValue => "smart.rules.needs_value",
        /// The validation reason for a row with no field chosen.
        RulesNeedsField => "smart.rules.needs_field",
        /// The validation reason for a value of the wrong kind.
        RulesUnreadableValue => "smart.rules.unreadable_value",
        /// The validation reason for a comparison the field refuses.
        RulesNeedsComparison => "smart.rules.needs_comparison",
        /// The save reason for an empty rule tree.
        RulesAddRuleToSave => "smart.rules.add_rule_to_save",

        /// The built-in empty state's add-folder action.
        EmptyAddMusicFolder => "smart.empty.add_music_folder",
        /// The Favorites empty title.
        EmptyFavoritesTitle => "smart.empty.favorites_title",
        /// The Favorites empty hint.
        EmptyFavoritesHint => "smart.empty.favorites_hint",
        /// The Recently Added empty title for an empty library.
        EmptyNothingAddedYet => "smart.empty.nothing_added_yet",
        /// The add-folder hint shared by empty built-ins.
        EmptyAddFolderHint => "smart.empty.add_folder_hint",
        /// The Recently Added empty title for a populated library.
        EmptyNothingAddedRecently => "smart.empty.nothing_added_recently",
        /// The Recently Added empty hint.
        EmptyNothingAddedRecentlyHint => "smart.empty.nothing_added_recently_hint",
        /// The Most Played and Recently Played empty title.
        EmptyNoPlaysTitle => "smart.empty.no_plays_title",
        /// The Most Played and Recently Played empty hint.
        EmptyNoPlaysHint => "smart.empty.no_plays_hint",
        /// The Never Played empty title for a populated library.
        EmptyNoUnplayedTitle => "smart.empty.no_unplayed_title",
        /// The Never Played empty hint for a populated library.
        EmptyNoUnplayedHint => "smart.empty.no_unplayed_hint",
        /// The Lost Gems empty title.
        EmptyLostGemsTitle => "smart.empty.lost_gems_title",
        /// The Lost Gems empty hint.
        EmptyLostGemsHint => "smart.empty.lost_gems_hint",
        /// The custom list's empty title.
        EmptyCustomTitle => "smart.empty.custom_title",
        /// The custom list's empty hint.
        EmptyCustomHint => "smart.empty.custom_hint",
        /// The custom empty state's Edit control label.
        EmptyCustomEditAria => "smart.empty.custom_edit_aria",

        /// The built-in header's truncated listing count; `shown` and
        /// `tracks` are arguments, the latter a rendered plural count.
        HeaderShowingOf => "smart.header.showing_of",
        /// The built-in header's read-only count; `tracks` is a rendered
        /// plural count.
        HeaderReadOnly => "smart.header.read_only",
        /// The built-in header's Play control label.
        ActionPlaySmartList => "smart.action.play_smart_list",
        /// The built-in header's Shuffle control label.
        ActionShuffleSmartList => "smart.action.shuffle_smart_list",
        /// The custom header's Play control label.
        ActionPlayList => "smart.action.play_list",
        /// The list actions menu's Edit rules item.
        ActionEditRules => "smart.action.edit_rules",
        /// The list actions menu's Rename list item.
        ActionRenameList => "smart.action.rename_list",
        /// The list actions menu's Duplicate list item.
        ActionDuplicateList => "smart.action.duplicate_list",
        /// The list actions menu's Delete list item and delete band label.
        ActionDeleteList => "smart.action.delete_list",
        /// The list actions menu button's accessible label.
        ActionMoreListActions => "smart.action.more",
        /// The sort control's accessible label.
        SortAria => "smart.sort.aria",
        /// The track-order sort label.
        SortTrackOrder => "smart.sort.track_order",
        /// The reversed track-order sort label.
        SortTrackOrderReversed => "smart.sort.track_order_reversed",
        /// The title ascending sort label.
        SortTitleAsc => "smart.sort.title_asc",
        /// The title descending sort label.
        SortTitleDesc => "smart.sort.title_desc",
        /// The artist ascending sort label.
        SortArtistAsc => "smart.sort.artist_asc",
        /// The artist descending sort label.
        SortArtistDesc => "smart.sort.artist_desc",
        /// The album ascending sort label.
        SortAlbumAsc => "smart.sort.album_asc",
        /// The album descending sort label.
        SortAlbumDesc => "smart.sort.album_desc",
        /// The time ascending sort label.
        SortTimeAsc => "smart.sort.time_asc",
        /// The time descending sort label.
        SortTimeDesc => "smart.sort.time_desc",
        /// The rename band's name field label and placeholder.
        RenameListName => "smart.rename.list_name",
        /// The status when a list left the store before the action.
        StatusListNoLongerExists => "smart.status.list_no_longer_exists",
        /// The delete confirmation question.
        DeleteConfirm => "smart.delete.confirm",
        /// The delete band's cancel action.
        DeleteKeepList => "smart.delete.keep_list",
    }
}
