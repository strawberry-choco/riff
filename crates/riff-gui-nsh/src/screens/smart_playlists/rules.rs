//! The Custom Smart Playlist draft: the editable mirror of
//! [`SmartPlaylistTree`], its typed value buffers, its conversions, and the
//! save gate the editor runs before one store write.
//!
//! Every refusal sentence is the egui editor's, so a listener who met the
//! old surface reads the same words here: the unreadable-row block, the
//! two field/comparison gaps, the missing value and the catalog's value-type
//! sentence.
//!
//! The value half is a typed [`RuleValueDraft`], not one string: a duration
//! keeps its three wells (and therefore its milliseconds), a date keeps a
//! [`riff_backend::domain::CivilDateTime`] (and therefore its seconds), and
//! yes/no keeps its bool. A draft is read back through
//! [`RuleValueDraft::value`], which is where blank text becomes a missing
//! value rather than `Text("")` — the store's [`Rule::is_fully_formed`]
//! accepts an empty needle, so the frontend must refuse it first.

use riff_backend::app::store::{SmartPlaylistTree, UnreadableRule};
use riff_backend::domain::PlaylistId;
use riff_backend::domain::field_catalog::ValueWidget;
use riff_backend::domain::{
    Combine, Comparison, MatchableField, RootBox, Rule, RuleBox, RuleChild, RuleValue,
};
use riff_backend::domain::{ValueType, field_catalog};

use crate::screens::smart_playlists::date_picker;

/// The words an unreadable row wears, the egui editor's copy.
pub const UNREADABLE_ROW_WORDS: &str = "riff can't understand this rule";
/// Why Save refuses while one is in the tree.
pub const UNREADABLE_BLOCK_REASON: &str =
    "riff can't understand this rule — delete the row to save the list";

/// The depth cap the editor's group control honors (the egui
/// `MAX_RULE_BOX_LEVELS`).
pub const MAX_RULE_BOX_LEVELS: usize = 7;

/// How many Library values one open picker offers — a screenful and no more,
/// capped here as the egui editor's `PICKER_LIMIT` was.
pub const PICKER_LIMIT: usize = 50;

/// A row whose value is blank or not yet entered.
pub const NEEDS_A_VALUE: &str = "this rule needs a value";
/// A row no field has been chosen for yet.
pub const NEEDS_A_FIELD: &str = "this rule needs a field";
/// A row whose value cannot be read as its field's kind.
pub const UNREADABLE_VALUE: &str = "this rule's value can't be read as this field's kind";
/// A row whose comparison the field does not permit (only reachable from a
/// hand-edited draft; a field change resets it).
pub const NEEDS_A_COMPARISON: &str = "this rule needs a comparison";

/// One rule row's value half, held as the buffers the catalog's widget ideas
/// call for. Typed text stays text until it is committed, so a half-typed
/// value is still editable and nothing is re-read while the listener types.
#[derive(Debug, Clone, PartialEq)]
pub enum RuleValueDraft {
    /// The comparison takes no value at all (`is missing`).
    NoValue,
    /// One needle well: the text fields, and the pickable fields beside their
    /// picker.
    Text(String),
    /// One whole-number well: year, play count, sample rate, channels.
    Number(String),
    /// The day-window well: a whole number of days.
    Days(String),
    /// Three wells merged into one whole-millisecond value.
    Duration {
        /// The hours well.
        hours: String,
        /// The minutes well.
        minutes: String,
        /// The seconds well: whole seconds only.
        seconds: String,
        /// The exact stored value, while the wells still spell it: a value
        /// loaded from the store keeps its milliseconds until the listener
        /// touches a well, so opening and saving a list never rewrites one.
        exact_millis: Option<u64>,
    },
    /// The date picker's controlled value: a zone-less day, time and second.
    DateTime(Option<riff_backend::domain::CivilDateTime>),
    /// The yes/no answer, chosen rather than typed.
    YesNo(bool),
}

impl RuleValueDraft {
    /// The empty buffers the catalog's widget ideas for a field/comparison
    /// call for. No ideas means no value.
    #[must_use]
    pub fn for_widgets(widgets: &'static [ValueWidget]) -> Self {
        if widgets.contains(&ValueWidget::Duration) {
            return Self::Duration {
                hours: String::new(),
                minutes: String::new(),
                seconds: String::new(),
                exact_millis: None,
            };
        }
        if widgets.contains(&ValueWidget::DateWindow) {
            return Self::Days(String::new());
        }
        if widgets.contains(&ValueWidget::DateTime) {
            return Self::DateTime(None);
        }
        if widgets.contains(&ValueWidget::YesNo) {
            return Self::YesNo(false);
        }
        if widgets.contains(&ValueWidget::Number) {
            return Self::Number(String::new());
        }
        if widgets.contains(&ValueWidget::Text) {
            return Self::Text(String::new());
        }
        Self::NoValue
    }

    /// Buffers that re-show a stored or committed value, so reopening an
    /// editor never silently rewrites the Rule it displays.
    #[must_use]
    pub fn from_value(value: &RuleValue) -> Self {
        match value {
            RuleValue::Text(text) => Self::Text(text.clone()),
            RuleValue::Number(number) => Self::Number(number.to_string()),
            RuleValue::DurationMillis(millis) => {
                let (hours, minutes, seconds) = date_picker::split_millis(*millis);
                Self::Duration {
                    hours,
                    minutes,
                    seconds,
                    exact_millis: Some(*millis),
                }
            }
            RuleValue::Days(days) => Self::Days(days.to_string()),
            RuleValue::DateTime(at) => Self::DateTime(Some(*at)),
            RuleValue::YesNo(yes) => Self::YesNo(*yes),
        }
    }

    /// The answer these buffers spell for `field` under `comparison` — the
    /// typed value, no value at all where the comparison draws none, or the
    /// sentence naming what is wrong.
    pub fn value(
        &self,
        field: MatchableField,
        comparison: Comparison,
    ) -> Result<Option<RuleValue>, String> {
        let widgets = field_catalog::spec(field).value_widgets(comparison);
        if widgets.is_empty() {
            return Ok(None);
        }
        match self {
            Self::NoValue => Err(NEEDS_A_VALUE.to_owned()),
            Self::Text(text) => {
                // Absent text and empty text are the same absence everywhere
                // else in riff. The text itself is never trimmed: a Rule tests
                // the tag, and the tag is what the listener typed.
                if text.trim().is_empty() {
                    Err(NEEDS_A_VALUE.to_owned())
                } else {
                    Ok(Some(RuleValue::Text(text.clone())))
                }
            }
            Self::Number(text) => {
                let text = text.trim();
                if text.is_empty() {
                    return Err(NEEDS_A_VALUE.to_owned());
                }
                text.parse::<i64>()
                    .map(|number| Some(RuleValue::Number(number)))
                    .map_err(|_| UNREADABLE_VALUE.to_owned())
            }
            Self::Days(text) => {
                let text = text.trim();
                if text.is_empty() {
                    return Err(NEEDS_A_VALUE.to_owned());
                }
                text.parse::<u32>()
                    .map(|days| Some(RuleValue::Days(days)))
                    .map_err(|_| UNREADABLE_VALUE.to_owned())
            }
            Self::Duration {
                hours,
                minutes,
                seconds,
                exact_millis,
            } => {
                // An untouched stored value keeps its milliseconds: the wells
                // only ever show whole seconds, so re-merging them would
                // silently rewrite a value the listener never edited.
                if let Some(millis) = exact_millis {
                    return Ok(Some(RuleValue::DurationMillis(*millis)));
                }
                match date_picker::merge_millis(hours, minutes, seconds) {
                    date_picker::Boxed::Parsed(millis) => {
                        Ok(Some(RuleValue::DurationMillis(millis)))
                    }
                    date_picker::Boxed::Empty => Err(NEEDS_A_VALUE.to_owned()),
                    date_picker::Boxed::Invalid => Err(UNREADABLE_VALUE.to_owned()),
                }
            }
            Self::DateTime(at) => at
                .map(|at| Some(RuleValue::DateTime(at)))
                .ok_or_else(|| NEEDS_A_VALUE.to_owned()),
            Self::YesNo(yes) => Ok(Some(RuleValue::YesNo(*yes))),
        }
    }
}

/// One rule row's editable state.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleDraft {
    /// The chosen Matchable Field; the catalog always has a row for it.
    pub field: MatchableField,
    /// The chosen comparison. Always one the field permits: a field change
    /// resets an illegal comparison rather than keeping it.
    pub comparison: Comparison,
    /// Whether the listener has chosen a field yet. A fresh row carries the
    /// catalog's first field's row internally but presents nothing as chosen,
    /// so the editor can invite a choice instead of guessing one.
    pub field_chosen: bool,
    /// The single Not control. `is not missing` is not a stored operator: it
    /// is this flag beside [`Comparison::IsMissing`].
    pub negated: bool,
    /// The value half, as the catalog's widget ideas shape it.
    pub value: RuleValueDraft,
    /// The value the row last committed — accepted on Enter, a selection, a
    /// picker choice or a date choice. The live match count derives its tree
    /// from this, so a shape derived from buffers cannot move per keystroke.
    pub committed: Option<RuleValue>,
}

impl RuleDraft {
    /// The empty row a new Rule starts from: no field chosen, no comparison
    /// presented, and no value.
    #[must_use]
    pub fn blank() -> Self {
        let field = MatchableField::Artist;
        let comparison = Comparison::Is;
        Self {
            field,
            comparison,
            field_chosen: false,
            negated: false,
            value: RuleValueDraft::NoValue,
            committed: None,
        }
    }

    /// The draft that re-shows a stored Rule, so an editor opening a saved
    /// tree hands back the same tree if nothing was changed.
    #[must_use]
    pub fn from_rule(rule: &Rule) -> Self {
        let widgets = field_catalog::spec(rule.field()).value_widgets(rule.comparison());
        let value = rule.value().map_or_else(
            || RuleValueDraft::for_widgets(widgets),
            RuleValueDraft::from_value,
        );
        Self {
            field: rule.field(),
            comparison: rule.comparison(),
            field_chosen: true,
            negated: rule.is_negated(),
            value,
            committed: rule.value().cloned(),
        }
    }

    /// The catalog's widget ideas for the current field and comparison —
    /// empty while no field is chosen, and empty where no value is entered,
    /// which is `is missing`'s case.
    #[must_use]
    pub fn value_widgets(&self) -> &'static [ValueWidget] {
        if !self.field_chosen {
            return &[];
        }
        field_catalog::spec(self.field).value_widgets(self.comparison)
    }

    /// The answer the live buffers spell.
    pub fn value(&self) -> Result<Option<RuleValue>, String> {
        if !self.field_chosen {
            return Ok(None);
        }
        self.value.value(self.field, self.comparison)
    }

    /// Choose a field — the one act that makes the row answerable — resetting
    /// a comparison the new field does not permit (and the negation that went
    /// with it), and rebuilding the value buffers only where the catalog's
    /// widget ideas changed: a listener moving from Artist to Album keeps
    /// their needle.
    pub fn choose_field(&mut self, field: MatchableField) {
        if self.field_chosen && self.field == field {
            return;
        }
        let before = self.value_widgets();
        self.field = field;
        self.field_chosen = true;
        if !field_catalog::spec(field).permits(self.comparison) {
            self.comparison = default_comparison(field);
            self.negated = false;
        }
        self.rebuild_if_changed(before);
    }

    /// Choose a comparison. `negate` is how the two absence spellings own the
    /// Not control: `is missing` clears it, `is not missing` sets it, and
    /// every other comparison leaves it where the listener put it.
    pub fn choose_comparison(&mut self, comparison: Comparison, negate: Option<bool>) {
        let before = self.value_widgets();
        self.field_chosen = true;
        self.comparison = comparison;
        if let Some(negated) = negate {
            self.negated = negated;
        }
        self.rebuild_if_changed(before);
    }

    /// The Not control.
    pub fn set_negated(&mut self, negated: bool) {
        self.negated = negated;
    }

    /// Land a value the row's controls accepted outright: a yes/no answer, a
    /// Library pick or a picked date.
    pub fn commit(&mut self, value: RuleValue) {
        if self.value_widgets().is_empty() {
            // A value cannot be drawn here, so it cannot be stored either:
            // `is missing` keeps its value column NULL.
            self.value = RuleValueDraft::NoValue;
            self.committed = None;
            return;
        }
        self.value = RuleValueDraft::from_value(&value);
        self.committed = Some(value);
    }

    /// Land the live buffers' answer (Enter in a well). `false` when the
    /// buffers spell no readable answer, which leaves the last commit in
    /// place.
    pub fn commit_live(&mut self) -> bool {
        match self.value() {
            Ok(value) => {
                self.committed = value;
                true
            }
            Err(_) => false,
        }
    }

    /// Forget the committed answer once a buffer edit moved the row's live
    /// answer away from it — the count holds still until the next commit.
    pub fn settle(&mut self) {
        let live = self.value().ok().flatten();
        if live != self.committed {
            self.committed = None;
        }
    }

    /// Rebuild the value buffers when the widget ideas moved.
    fn rebuild_if_changed(&mut self, before: &'static [ValueWidget]) {
        let after = self.value_widgets();
        if before != after {
            self.value = RuleValueDraft::for_widgets(after);
            self.committed = None;
        }
    }
}

/// The comparison a field offers first — the reset a field change lands on.
fn default_comparison(field: MatchableField) -> Comparison {
    field_catalog::spec(field)
        .comparisons()
        .first()
        .copied()
        .unwrap_or(Comparison::Is)
}

/// One child of a draft box, in the box's one interleaved sibling order.
#[derive(Debug, Clone, PartialEq)]
pub enum ChildDraft {
    /// A leaf test.
    Rule(RuleDraft),
    /// A nested box, holding more of both.
    Box(BoxDraft),
    /// A stored row this build cannot interpret, exactly as the store
    /// reported it: shown at its stored position, removable, and blocking
    /// Save until it goes.
    Unreadable(UnreadableRule),
}

/// One draft box: its combine word and its one shared sibling order.
#[derive(Debug, Clone, PartialEq)]
pub struct BoxDraft {
    pub combine: Combine,
    pub children: Vec<ChildDraft>,
}

impl BoxDraft {
    /// A box that combines with `combine` and holds nothing yet.
    #[must_use]
    pub const fn empty(combine: Combine) -> Self {
        Self {
            combine,
            children: Vec::new(),
        }
    }

    /// The draft that re-shows a stored box — every Rule and nested box, in
    /// the stored order, never flattened.
    #[must_use]
    pub fn from_rule_box(boxed: &RuleBox) -> Self {
        Self {
            combine: boxed.combine(),
            children: boxed
                .children()
                .iter()
                .map(|child| match child {
                    RuleChild::Rule(rule) => ChildDraft::Rule(RuleDraft::from_rule(rule)),
                    RuleChild::Box(nested) => ChildDraft::Box(Self::from_rule_box(nested)),
                })
                .collect(),
        }
    }

    /// How many Rules this box and every box below it holds. Unreadable rows
    /// are not counted: riff cannot see what they ask.
    #[must_use]
    pub fn rule_count(&self) -> usize {
        self.children
            .iter()
            .map(|child| match child {
                ChildDraft::Rule(_) => 1,
                ChildDraft::Box(nested) => nested.rule_count(),
                ChildDraft::Unreadable(_) => 0,
            })
            .sum()
    }

    /// The box `path` names, if this box holds it.
    #[must_use]
    pub fn box_at(&self, path: &[usize]) -> Option<&Self> {
        let Some((first, rest)) = path.split_first() else {
            return Some(self);
        };
        match self.children.get(*first)? {
            ChildDraft::Box(nested) => nested.box_at(rest),
            ChildDraft::Rule(_) | ChildDraft::Unreadable(_) => None,
        }
    }

    /// The box `path` names, mutably — where every structural edit lands.
    pub fn box_at_mut(&mut self, path: &[usize]) -> Option<&mut Self> {
        let Some((first, rest)) = path.split_first() else {
            return Some(self);
        };
        match self.children.get_mut(*first)? {
            ChildDraft::Box(nested) => nested.box_at_mut(rest),
            ChildDraft::Rule(_) | ChildDraft::Unreadable(_) => None,
        }
    }

    /// Append one blank Rule row to the box `parent` names.
    pub fn add_rule(&mut self, parent: &[usize]) {
        if let Some(boxed) = self.box_at_mut(parent) {
            boxed.children.push(ChildDraft::Rule(RuleDraft::blank()));
        }
    }

    /// Append one new box, holding one blank Rule, to the box `parent` names.
    pub fn add_box(&mut self, parent: &[usize]) {
        if let Some(boxed) = self.box_at_mut(parent) {
            let mut nested = Self::empty(Combine::All);
            nested.children.push(ChildDraft::Rule(RuleDraft::blank()));
            boxed.children.push(ChildDraft::Box(nested));
        }
    }

    /// Remove the child at `parent`/`index` — a Rule, or a whole box with
    /// everything inside it.
    pub fn remove_child(&mut self, parent: &[usize], index: usize) {
        if let Some(boxed) = self.box_at_mut(parent)
            && index < boxed.children.len()
        {
            boxed.children.remove(index);
        }
    }

    /// Move the child at `parent`/`from` to position `to` in the box's one
    /// interleaved sibling order. A self-move and any out-of-range index
    /// change nothing, and `false` says so.
    pub fn move_child(&mut self, parent: &[usize], from: usize, to: usize) -> bool {
        let Some(boxed) = self.box_at_mut(parent) else {
            return false;
        };
        if from == to || from >= boxed.children.len() || to >= boxed.children.len() {
            return false;
        }
        let moved = boxed.children.remove(from);
        boxed.children.insert(to, moved);
        true
    }

    /// Set the combine word of the box `path` names.
    pub fn set_combine(&mut self, path: &[usize], combine: Combine) {
        if let Some(boxed) = self.box_at_mut(path) {
            boxed.combine = combine;
        }
    }

    /// Put every Unreadable Rule the store reported back where it sits.
    ///
    /// This is not an index match: an [`UnreadableRule`] carries a `box_path`
    /// counted in **box children only**, and a `position` in the box's one
    /// interleaved sibling numbering — the numbering this draft's children
    /// are in. So the path is walked through the draft's interleaved children
    /// skipping non-boxes, and the row is inserted at its stored position
    /// (clamped to the end). Inserting in increasing position order keeps
    /// every earlier entry where it belongs.
    pub fn insert_unreadable(&mut self, rules: &[UnreadableRule]) {
        let mut ordered: Vec<&UnreadableRule> = rules.iter().collect();
        ordered.sort_by(|left, right| {
            left.box_path()
                .cmp(right.box_path())
                .then(left.position().cmp(&right.position()))
        });
        for rule in ordered {
            let Some(boxed) = self.box_at_boxes_mut(rule.box_path()) else {
                continue;
            };
            let index = rule.position().min(boxed.children.len());
            boxed
                .children
                .insert(index, ChildDraft::Unreadable(rule.clone()));
        }
    }

    /// The box a **box-only** path names, mutably: `indices` count the box
    /// children at each step, exactly the numbering
    /// [`UnreadableRule::box_path`] uses, while this draft's children
    /// interleave Rules among those boxes.
    fn box_at_boxes_mut(&mut self, indices: &[usize]) -> Option<&mut Self> {
        let Some((first, rest)) = indices.split_first() else {
            return Some(self);
        };
        let mut seen = 0_usize;
        for child in &mut self.children {
            if let ChildDraft::Box(nested) = child {
                if seen == *first {
                    return nested.box_at_boxes_mut(rest);
                }
                seen += 1;
            }
        }
        None
    }
}

/// A problem with one row of the draft, and the slot it sits in — what lets
/// Save point at the offending row instead of reporting that "a rule is
/// incomplete".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleProblem {
    /// The path of the box whose sibling list holds the row.
    pub path: Vec<usize>,
    /// The row's index in that box's interleaved sibling list.
    pub index: usize,
    /// The sentence, ready to paint.
    pub reason: String,
}

impl RuleProblem {
    /// Whether this problem is the one at `path`/`index`.
    #[must_use]
    pub fn at(&self, path: &[usize], index: usize) -> bool {
        self.path == path && self.index == index
    }
}

/// The problem at `path`/`index`, if the last Save named one.
#[must_use]
pub fn problem_at<'a>(
    problems: &'a [RuleProblem],
    path: &[usize],
    index: usize,
) -> Option<&'a str> {
    problems
        .iter()
        .find(|problem| problem.at(path, index))
        .map(|problem| problem.reason.as_str())
}

/// Which answer each Rule row is spelled from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    /// Save refuses exactly the tree the listener is looking at, so it spells
    /// from the live parse of the typing buffers.
    Live,
    /// The live match line counts a shape that holds still while the listener
    /// types, so it spells from each row's committed answers.
    Committed,
}

/// The whole draft: the list's identity (none while creating), its name and
/// the tree.
#[derive(Debug, Clone, PartialEq)]
pub struct SmartDraft {
    pub id: Option<PlaylistId>,
    pub name: String,
    pub root: BoxDraft,
}

impl SmartDraft {
    /// A fresh draft: one empty rule in an all-box.
    #[must_use]
    pub fn new() -> Self {
        Self {
            id: None,
            name: String::new(),
            root: BoxDraft {
                combine: Combine::All,
                children: vec![ChildDraft::Rule(RuleDraft::blank())],
            },
        }
    }

    /// The draft a stored list loads into — its whole tree, Unreadable rows
    /// included at their stored positions.
    #[must_use]
    pub fn of_list(id: PlaylistId, name: String, tree: &SmartPlaylistTree) -> Self {
        let mut root = BoxDraft::from_rule_box(tree.root().inner());
        root.insert_unreadable(tree.unreadable());
        Self {
            id: Some(id),
            name,
            root,
        }
    }

    /// The root's rule count, at every depth.
    #[must_use]
    pub fn rule_count(&self) -> usize {
        self.root.rule_count()
    }

    /// Every reason Save refuses the draft's rows for, each at the slot of the
    /// row it is about, in draw order.
    #[must_use]
    pub fn problems(&self) -> Vec<RuleProblem> {
        let mut problems = Vec::new();
        build_box(&self.root, &mut Vec::new(), Source::Live, &mut problems);
        problems
    }

    /// The same vocabulary, read from each row's committed answers.
    #[must_use]
    pub fn committed_problems(&self) -> Vec<RuleProblem> {
        let mut problems = Vec::new();
        build_box(
            &self.root,
            &mut Vec::new(),
            Source::Committed,
            &mut problems,
        );
        problems
    }

    /// The save gate: the rows' own sentences first, then the empty tree.
    /// `Ok` carries the storable tree.
    pub fn to_tree(&self) -> Result<RootBox, Vec<String>> {
        self.spell(Source::Live)
    }

    /// The tree the live count counts — each row from its committed answer —
    /// or the sentences saying why there is no count to show.
    pub fn committed_tree(&self) -> Result<RootBox, Vec<String>> {
        self.spell(Source::Committed)
    }

    /// Whether the draft differs from what was loaded or last saved.
    #[must_use]
    pub fn differs_from(&self, saved: &Self) -> bool {
        self != saved
    }

    /// The one spelling walk behind [`Self::to_tree`] and
    /// [`Self::committed_tree`].
    fn spell(&self, source: Source) -> Result<RootBox, Vec<String>> {
        let mut problems = Vec::new();
        let root = build_box(&self.root, &mut Vec::new(), source, &mut problems);
        let mut reasons: Vec<String> = problems.into_iter().map(|problem| problem.reason).collect();
        if self.rule_count() == 0 {
            reasons.push("Add a rule to save this list.".to_owned());
        }
        if reasons.is_empty() {
            Ok(RootBox::new(root))
        } else {
            Err(reasons)
        }
    }
}

impl Default for SmartDraft {
    fn default() -> Self {
        Self::new()
    }
}

/// One recursive spelling walk: the storable box this draft spells, with every
/// blocking row recorded at its own slot.
fn build_box(
    draft: &BoxDraft,
    path: &mut Vec<usize>,
    source: Source,
    problems: &mut Vec<RuleProblem>,
) -> RuleBox {
    let mut children = Vec::with_capacity(draft.children.len());
    for (index, child) in draft.children.iter().enumerate() {
        match child {
            ChildDraft::Rule(rule) => {
                if let Some(built) = build_rule(rule, path, index, source, problems) {
                    children.push(RuleChild::Rule(built));
                }
            }
            ChildDraft::Box(nested) => {
                path.push(index);
                let built = build_box(nested, path, source, problems);
                path.pop();
                children.push(RuleChild::Box(built));
            }
            ChildDraft::Unreadable(_) => problems.push(RuleProblem {
                path: path.clone(),
                index,
                reason: UNREADABLE_BLOCK_REASON.to_owned(),
            }),
        }
    }
    RuleBox::new(draft.combine).with_children(children)
}

/// One row spelled from `source`, or the problem that stopped it.
fn build_rule(
    draft: &RuleDraft,
    path: &[usize],
    index: usize,
    source: Source,
    problems: &mut Vec<RuleProblem>,
) -> Option<Rule> {
    let push = |problems: &mut Vec<RuleProblem>, reason: String| {
        problems.push(RuleProblem {
            path: path.to_vec(),
            index,
            reason,
        });
    };
    if !draft.field_chosen {
        push(problems, NEEDS_A_FIELD.to_owned());
        return None;
    }
    if !field_catalog::spec(draft.field).permits(draft.comparison) {
        push(problems, NEEDS_A_COMPARISON.to_owned());
        return None;
    }
    let value = match source {
        Source::Live => match draft.value() {
            Ok(value) => value,
            Err(reason) => {
                push(problems, reason);
                return None;
            }
        },
        Source::Committed => {
            if draft.value_widgets().is_empty() {
                None
            } else if let Some(value) = draft.committed.as_ref() {
                Some(value.clone())
            } else {
                push(problems, NEEDS_A_VALUE.to_owned());
                return None;
            }
        }
    };
    let rule = Rule::new(draft.field, draft.comparison, value);
    let rule = if draft.negated { rule.negated() } else { rule };
    if rule.is_fully_formed() {
        Some(rule)
    } else {
        push(problems, UNREADABLE_VALUE.to_owned());
        None
    }
}

/// A comparison's display word — the egui editor's copy, `is not missing`
/// included even though it is not a stored operator.
#[must_use]
pub fn comparison_label(comparison: Comparison) -> &'static str {
    match comparison {
        Comparison::Is => "is",
        Comparison::Contains => "contains",
        Comparison::GreaterThan => "is greater than",
        Comparison::LessThan => "is less than",
        Comparison::EqualTo => "is equal to",
        Comparison::InLast => "in the last",
        Comparison::Before => "is before",
        Comparison::After => "is after",
        Comparison::IsMissing => "is missing",
    }
}

/// A combine word's one-word label, inside the root box's sentence.
#[must_use]
pub fn combine_label(combine: Combine) -> &'static str {
    match combine {
        Combine::All => "all",
        Combine::Any => "any",
    }
}

/// The same choice spelled out as the clause it is — a nested box's header.
#[must_use]
pub fn combine_phrase(combine: Combine) -> &'static str {
    match combine {
        Combine::All => "all of the following are true",
        Combine::Any => "any of the following are true",
    }
}

/// Whether a field's Library values are numeric, so the picker reads the
/// numeric half.
#[must_use]
pub fn picker_is_numeric(field: MatchableField) -> bool {
    matches!(field_catalog::spec(field).value_type(), ValueType::Number)
}

/// Whether a field is a plain yes/no flag: one `is` comparison over a
/// two-valued fact with no absent state. The editor draws such a row as a
/// `No | Yes` choice instead of the comparison, Not and value controls.
#[must_use]
pub fn is_boolean(field: MatchableField) -> bool {
    let row = field_catalog::spec(field);
    row.value_type() == ValueType::YesNo
        && row.comparisons().len() == 1
        && row.comparisons()[0] == Comparison::Is
        && !row.can_be_absent()
}

#[cfg(test)]
mod tests {
    use super::*;
    use riff_backend::domain::CivilDateTime;

    fn a_draft(value: RuleValue, field: MatchableField, comparison: Comparison) -> RuleDraft {
        let mut draft = RuleDraft::blank();
        draft.field = field;
        draft.comparison = comparison;
        draft.field_chosen = true;
        draft.value = RuleValueDraft::from_value(&value);
        draft.committed = Some(value);
        draft
    }

    #[test]
    fn an_unchosen_row_needs_a_field() {
        let draft = SmartDraft::new();
        assert_eq!(draft.to_tree(), Err(vec![NEEDS_A_FIELD.to_owned()]));
        assert_eq!(draft.committed_tree(), Err(vec![NEEDS_A_FIELD.to_owned()]));
        assert_eq!(draft.problems()[0].reason, NEEDS_A_FIELD);
        assert_eq!(draft.committed_problems()[0].reason, NEEDS_A_FIELD);
    }

    #[test]
    fn choosing_a_field_makes_the_row_answerable() {
        let mut row = RuleDraft::blank();
        assert!(!row.field_chosen);
        assert!(row.value_widgets().is_empty());
        assert_eq!(row.value(), Ok(None));

        row.choose_field(MatchableField::Artist);
        assert!(row.field_chosen);
        assert!(row.value_widgets().contains(&ValueWidget::Text));
        assert_eq!(row.value(), Err(NEEDS_A_VALUE.to_owned()));
        row.value = RuleValueDraft::Text("Björk".to_owned());
        assert_eq!(row.value(), Ok(Some(RuleValue::Text("Björk".to_owned()))));

        let mut via_comparison = RuleDraft::blank();
        via_comparison.choose_comparison(Comparison::Contains, None);
        assert!(via_comparison.field_chosen);
        assert!(via_comparison.value_widgets().contains(&ValueWidget::Text));
    }

    #[test]
    fn only_the_flag_fields_answer_with_a_boolean() {
        let flags: Vec<MatchableField> = MatchableField::ALL
            .iter()
            .copied()
            .filter(|field| is_boolean(*field))
            .collect();
        assert_eq!(
            flags,
            vec![MatchableField::Favorite, MatchableField::Lossless]
        );
        for field in [
            MatchableField::Artist,
            MatchableField::Year,
            MatchableField::Duration,
            MatchableField::LastPlayed,
        ] {
            assert!(
                !is_boolean(field),
                "{} answers with more than a plain flag",
                field.stored_id()
            );
        }
    }

    #[test]
    fn committing_a_boolean_lands_a_yes_or_no() {
        let mut row = RuleDraft::blank();
        row.choose_field(MatchableField::Favorite);
        assert!(is_boolean(row.field));
        row.commit(RuleValue::YesNo(true));
        assert_eq!(row.committed, Some(RuleValue::YesNo(true)));
        assert_eq!(row.value(), Ok(Some(RuleValue::YesNo(true))));

        let mut draft = SmartDraft::new();
        draft.root.children = vec![ChildDraft::Rule(row)];
        let tree = draft
            .committed_tree()
            .expect("a committed flag tree is whole");
        match tree.children() {
            [RuleChild::Rule(rule)] => {
                assert_eq!(rule.value(), Some(&RuleValue::YesNo(true)));
                assert!(!rule.is_negated());
            }
            _ => panic!("one committed rule"),
        }
    }

    #[test]
    fn every_value_round_trips_through_its_typed_draft() {
        let values = [
            (
                RuleValue::Text("Björk".to_owned()),
                MatchableField::Artist,
                Comparison::Is,
            ),
            (
                RuleValue::Number(1999),
                MatchableField::Year,
                Comparison::EqualTo,
            ),
            (
                RuleValue::DurationMillis(3_723_456),
                MatchableField::Duration,
                Comparison::GreaterThan,
            ),
            (
                RuleValue::Days(30),
                MatchableField::LastPlayed,
                Comparison::InLast,
            ),
            (
                RuleValue::DateTime(CivilDateTime {
                    year: 2024,
                    month: 3,
                    day: 5,
                    hour: 7,
                    minute: 8,
                    second: 9,
                }),
                MatchableField::LastPlayed,
                Comparison::Before,
            ),
            (
                RuleValue::YesNo(true),
                MatchableField::Favorite,
                Comparison::Is,
            ),
        ];
        for (value, field, comparison) in values {
            let draft = a_draft(value.clone(), field, comparison);
            assert_eq!(draft.value(), Ok(Some(value)));
        }
    }

    #[test]
    fn a_date_keeps_its_seconds() {
        let at = CivilDateTime {
            year: 2024,
            month: 3,
            day: 5,
            hour: 7,
            minute: 8,
            second: 9,
        };
        let draft = a_draft(
            RuleValue::DateTime(at),
            MatchableField::LastPlayed,
            Comparison::After,
        );
        assert_eq!(draft.value(), Ok(Some(RuleValue::DateTime(at))));
        assert_eq!(date_picker::format_civil(at), "2024-03-05 07:08:09");
        assert_eq!(date_picker::parse_civil("2024-03-05 07:08:09"), Ok(at));
    }

    #[test]
    fn an_untouched_duration_keeps_its_milliseconds() {
        let value = RuleValue::DurationMillis(3_723_456);
        let mut draft = a_draft(
            value.clone(),
            MatchableField::Duration,
            Comparison::GreaterThan,
        );
        let RuleValueDraft::Duration {
            ref hours,
            ref minutes,
            ref seconds,
            exact_millis,
        } = draft.value
        else {
            panic!("a duration row holds three wells");
        };
        assert_eq!(
            (hours.as_str(), minutes.as_str(), seconds.as_str()),
            ("1", "2", "3"),
            "the wells show whole seconds only"
        );
        assert_eq!(exact_millis, Some(3_723_456));
        assert_eq!(draft.value(), Ok(Some(value)));

        // Editing a well clears the exact value: the row now saves the whole
        // seconds its wells spell.
        if let RuleValueDraft::Duration {
            ref mut seconds,
            ref mut exact_millis,
            ..
        } = draft.value
        {
            *seconds = "4".to_owned();
            *exact_millis = None;
        }
        assert_eq!(
            draft.value(),
            Ok(Some(RuleValue::DurationMillis(3_724_000)))
        );
    }

    #[test]
    fn blank_text_needs_a_value_rather_than_an_empty_needle() {
        for text in ["", "   ", "\t"] {
            let draft = a_draft(
                RuleValue::Text(text.to_owned()),
                MatchableField::Artist,
                Comparison::Is,
            );
            assert_eq!(draft.value(), Err(NEEDS_A_VALUE.to_owned()));
        }
        let mut draft = SmartDraft::new();
        draft.root.children = vec![ChildDraft::Rule(a_draft(
            RuleValue::Text("  ".to_owned()),
            MatchableField::Artist,
            Comparison::Is,
        ))];
        assert_eq!(draft.to_tree(), Err(vec![NEEDS_A_VALUE.to_owned()]));
    }

    #[test]
    fn a_field_change_resets_an_illegal_comparison_and_its_negation() {
        let mut draft = a_draft(
            RuleValue::DurationMillis(1_000),
            MatchableField::Duration,
            Comparison::GreaterThan,
        );
        draft.set_negated(true);
        draft.choose_field(MatchableField::Favorite);
        assert_eq!(draft.comparison, Comparison::Is);
        assert!(!draft.negated);
        assert!(draft.value_widgets().contains(&ValueWidget::YesNo));
    }

    #[test]
    fn the_absence_spellings_own_the_not_control() {
        let mut draft = RuleDraft::blank();
        draft.set_negated(true);
        draft.choose_comparison(Comparison::IsMissing, Some(true));
        assert_eq!(draft.comparison, Comparison::IsMissing);
        assert!(draft.negated);
        assert_eq!(draft.value, RuleValueDraft::NoValue);
        draft.choose_comparison(Comparison::IsMissing, Some(false));
        assert!(!draft.negated);
        draft.choose_comparison(Comparison::Is, None);
        assert!(!draft.negated, "other comparisons leave the flag alone");
    }

    #[test]
    fn an_unreadable_row_lands_at_its_stored_position() {
        let whole = || {
            ChildDraft::Rule(a_draft(
                RuleValue::Number(1999),
                MatchableField::Year,
                Comparison::GreaterThan,
            ))
        };
        let mut draft = SmartDraft::new();
        draft.root.children = vec![whole(), whole(), whole()];
        draft.root.insert_unreadable(&[UnreadableRule::new(
            Vec::new(),
            1,
            "future_field".to_owned(),
            "is".to_owned(),
            false,
            None,
        )]);
        assert!(matches!(draft.root.children[1], ChildDraft::Unreadable(_)));
        assert_eq!(draft.root.children.len(), 4);
        assert_eq!(draft.problems().len(), 1);
        assert_eq!(draft.problems()[0].index, 1);
    }

    #[test]
    fn the_committed_tree_ignores_live_edits() {
        let mut draft = SmartDraft::new();
        let mut row = a_draft(
            RuleValue::Text("Björk".to_owned()),
            MatchableField::Artist,
            Comparison::Is,
        );
        row.settle();
        draft.root.children = vec![ChildDraft::Rule(row)];
        let committed = draft.committed_tree().expect("the commit is whole");
        assert_eq!(committed.rule_count(), 1);

        // The listener types on, uncommitted: the count's tree holds still.
        if let ChildDraft::Rule(row) = &mut draft.root.children[0] {
            row.value = RuleValueDraft::Text("Björk Gudmund".to_owned());
            row.settle();
        }
        assert_eq!(
            draft.committed_tree().expect_err("no commit yet"),
            vec![NEEDS_A_VALUE.to_owned()]
        );
        let live = draft.to_tree().expect("the live buffers are whole");
        assert_eq!(live.rule_count(), 1);
    }

    #[test]
    fn move_child_reorders_the_interleaved_siblings() {
        let mut draft = SmartDraft::new();
        draft.root.children = vec![
            ChildDraft::Rule(RuleDraft::blank()),
            ChildDraft::Box(BoxDraft::empty(Combine::Any)),
            ChildDraft::Rule(RuleDraft::blank()),
        ];
        assert!(draft.root.move_child(&[], 0, 2));
        assert!(matches!(draft.root.children[2], ChildDraft::Rule(_)));
        assert!(matches!(draft.root.children[0], ChildDraft::Box(_)));
        assert!(
            !draft.root.move_child(&[], 1, 1),
            "a self-move changes nothing"
        );
        assert!(
            !draft.root.move_child(&[], 0, 9),
            "an out-of-range move changes nothing"
        );
    }

    #[test]
    fn a_fresh_draft_round_trips_through_its_tree() {
        let mut draft = SmartDraft::new();
        draft.root.children = vec![ChildDraft::Rule(a_draft(
            RuleValue::Number(1999),
            MatchableField::Year,
            Comparison::GreaterThan,
        ))];
        let tree = SmartPlaylistTree::new(draft.to_tree().expect("a whole rule saves"));
        let loaded = SmartDraft::of_list(PlaylistId("x".to_owned()), "X".to_owned(), &tree);
        assert_eq!(loaded.root, draft.root);
    }

    #[test]
    fn the_unreadable_block_wins_over_everything() {
        let mut draft = SmartDraft::new();
        draft.root.children = vec![ChildDraft::Unreadable(UnreadableRule::new(
            Vec::new(),
            0,
            "future_field".to_owned(),
            "is".to_owned(),
            false,
            None,
        ))];
        let reasons = draft.to_tree().expect_err("unreadable blocks");
        assert_eq!(reasons[0], UNREADABLE_BLOCK_REASON);
    }

    #[test]
    fn a_half_filled_row_blocks_the_save_with_its_own_sentence() {
        let mut draft = SmartDraft::new();
        draft.root.children = vec![ChildDraft::Rule(a_draft(
            RuleValue::Number(1975),
            MatchableField::Year,
            Comparison::GreaterThan,
        ))];
        if let ChildDraft::Rule(row) = &mut draft.root.children[0] {
            row.value = RuleValueDraft::Number("not a year".to_owned());
        }
        let reasons = draft.to_tree().expect_err("an unreadable value blocks");
        assert_eq!(reasons, vec![UNREADABLE_VALUE.to_owned()]);
    }

    #[test]
    fn a_date_is_only_storable_inside_the_civil_range() {
        assert!(date_picker::parse_civil("2024-02-29").is_ok(), "a leap day");
        assert!(
            date_picker::parse_civil("2023-02-29").is_err(),
            "not a leap day"
        );
        assert!(
            date_picker::parse_civil("10000-01-01").is_err(),
            "four digits at most"
        );
        assert!(date_picker::parse_civil("2024-13-01").is_err());
        assert!(date_picker::parse_civil("2024-01-01 24:00").is_err());
        assert!(date_picker::parse_civil("2024-01-01 00:60").is_err());
    }

    // --- The box: one interleaved sibling order ----------------------------

    fn text_row(text: &str) -> ChildDraft {
        ChildDraft::Rule(a_draft(
            RuleValue::Text(text.to_owned()),
            MatchableField::Artist,
            Comparison::Is,
        ))
    }

    fn boxed_row(combine: Combine, children: Vec<ChildDraft>) -> ChildDraft {
        ChildDraft::Box(BoxDraft { combine, children })
    }

    fn unreadable_at(path: Vec<usize>, position: usize) -> UnreadableRule {
        UnreadableRule::new(
            path,
            position,
            "mood".to_owned(),
            "is".to_owned(),
            false,
            Some("calm".to_owned()),
        )
    }

    /// The child kinds of one box, in their one shared order.
    fn shape(boxed: &BoxDraft) -> Vec<&'static str> {
        boxed
            .children
            .iter()
            .map(|child| match child {
                ChildDraft::Rule(_) => "rule",
                ChildDraft::Box(_) => "box",
                ChildDraft::Unreadable(_) => "unreadable",
            })
            .collect()
    }

    /// The labels of one box's children, in order: a Rule by its value text, a
    /// nested Box by its first Rule's — enough identity to read a reordered
    /// list back.
    fn labels(boxed: &BoxDraft) -> Vec<String> {
        boxed
            .children
            .iter()
            .map(|child| match child {
                ChildDraft::Rule(rule) => match rule.value() {
                    Ok(Some(RuleValue::Text(text))) => text,
                    other => panic!("expected a text rule, got {other:?}"),
                },
                ChildDraft::Box(nested) => {
                    format!(
                        "box:{}",
                        labels(nested).first().cloned().unwrap_or_default()
                    )
                }
                ChildDraft::Unreadable(_) => panic!("an unreadable row spells no value"),
            })
            .collect()
    }

    #[test]
    fn rules_and_boxes_share_one_sibling_order() {
        let mut root = BoxDraft::empty(Combine::All);
        root.add_rule(&[]);
        root.add_box(&[]);
        root.add_rule(&[]);

        assert_eq!(shape(&root), vec!["rule", "box", "rule"]);
        let ChildDraft::Box(nested) = &root.children[1] else {
            panic!("the new group is the second child");
        };
        assert_eq!(
            shape(nested),
            vec!["rule"],
            "a new group holds one blank Rule, not an empty husk"
        );
        assert_eq!(root.rule_count(), 3, "the nested blank row counts too");
    }

    #[test]
    fn a_nested_box_counts_its_rules_at_every_depth() {
        let inner = |text: &str| text_row(text);
        let mut root = BoxDraft::empty(Combine::All);
        root.children = vec![
            boxed_row(
                Combine::Any,
                vec![inner("a"), boxed_row(Combine::All, vec![inner("b")])],
            ),
            inner("c"),
        ];

        assert_eq!(root.rule_count(), 3);
        assert_eq!(root.box_at(&[0]).map(BoxDraft::rule_count), Some(2));
        assert_eq!(root.box_at(&[0, 1]).map(BoxDraft::rule_count), Some(1));
        assert_eq!(
            root.box_at(&[0]).map(|boxed| boxed.combine),
            Some(Combine::Any)
        );
        assert_eq!(
            root.box_at(&[0, 1]).map(|boxed| boxed.combine),
            Some(Combine::All)
        );
    }

    #[test]
    fn removing_a_box_removes_everything_inside_it() {
        let mut root = BoxDraft::empty(Combine::All);
        root.children = vec![
            text_row("first"),
            boxed_row(
                Combine::Any,
                vec![
                    text_row("inner"),
                    boxed_row(Combine::All, vec![text_row("deep"), text_row("deeper")]),
                ],
            ),
            text_row("last"),
        ];
        assert_eq!(root.rule_count(), 1 + 1 + 2 + 1);

        root.remove_child(&[], 1);

        assert_eq!(shape(&root), vec!["rule", "rule"]);
        assert_eq!(root.rule_count(), 2);
        assert!(
            root.box_at(&[1]).is_none(),
            "the removed subtree is gone, not orphaned behind a Rule"
        );
    }

    #[test]
    fn a_nested_boxes_list_reorders_on_its_own() {
        let mut root = BoxDraft::empty(Combine::All);
        root.children = vec![
            boxed_row(
                Combine::All,
                vec![text_row("a"), text_row("b"), text_row("c")],
            ),
            text_row("outside"),
        ];

        assert!(root.move_child(&[0], 2, 0));

        assert_eq!(
            labels(root.box_at(&[0]).expect("the box")),
            vec!["c", "a", "b"]
        );
        assert_eq!(
            labels(&root),
            vec!["box:c", "outside"],
            "the parent's own list is untouched"
        );
    }

    #[test]
    fn moving_a_group_moves_every_rule_inside_it() {
        let mut root = BoxDraft::empty(Combine::All);
        root.children = vec![
            boxed_row(Combine::Any, vec![text_row("a"), text_row("b")]),
            text_row("c"),
        ];

        assert!(root.move_child(&[], 0, 1));

        assert_eq!(labels(&root), vec!["c", "box:a"]);
        assert_eq!(
            labels(root.box_at(&[1]).expect("the group moved whole")),
            vec!["a", "b"],
            "the group keeps its own order"
        );
    }

    #[test]
    fn a_move_on_a_path_that_names_no_box_changes_nothing() {
        let mut root = BoxDraft::empty(Combine::All);
        root.children = vec![text_row("a")];

        assert!(!root.move_child(&[3], 0, 0), "no box at that path");
        assert!(
            !root.move_child(&[0], 0, 0),
            "the path names a Rule, not a box"
        );
        assert_eq!(shape(&root), vec!["rule"]);
    }

    #[test]
    fn an_unreadable_row_lands_inside_the_box_a_box_only_path_names() {
        let mut root = BoxDraft::empty(Combine::All);
        root.children = vec![
            text_row("a"),
            text_row("b"),
            boxed_row(Combine::Any, vec![text_row("inner")]),
        ];

        root.insert_unreadable(&[unreadable_at(vec![0], 0)]);

        assert_eq!(
            shape(&root),
            vec!["rule", "rule", "box"],
            "the root's own children are untouched"
        );
        let ChildDraft::Box(nested) = &root.children[2] else {
            panic!("the box is the root's third child");
        };
        assert_eq!(
            shape(nested),
            vec!["unreadable", "rule"],
            "the box-only path names the box, not the root's index 0"
        );
    }

    #[test]
    fn unreadable_rows_keep_the_stored_gaps_between_typed_rules() {
        let mut root = BoxDraft::empty(Combine::All);
        root.children = vec![text_row("first"), text_row("second")];

        // Stored numbering 0..3, typed, unreadable, typed, unreadable — and
        // the side list arrives out of order.
        root.insert_unreadable(&[unreadable_at(Vec::new(), 3), unreadable_at(Vec::new(), 1)]);

        assert_eq!(
            shape(&root),
            vec!["rule", "unreadable", "rule", "unreadable"],
            "the stored numbering is rebuilt exactly, whatever order the side list arrived in"
        );
        let indexes: Vec<usize> = {
            let mut draft = SmartDraft::new();
            draft.root = root;
            draft
                .problems()
                .iter()
                .map(|problem| problem.index)
                .collect()
        };
        assert_eq!(indexes, vec![1, 3], "each block sits at its stored slot");
    }

    #[test]
    fn an_unreadable_row_is_never_counted_as_a_rule() {
        let mut draft = SmartDraft::new();
        draft.root.children = vec![
            text_row("a"),
            ChildDraft::Unreadable(unreadable_at(Vec::new(), 1)),
        ];

        assert_eq!(draft.rule_count(), 1);
        assert_eq!(
            draft.to_tree().unwrap_err(),
            vec![UNREADABLE_BLOCK_REASON.to_owned()]
        );
    }

    #[test]
    fn a_stored_tree_with_an_unreadable_row_loads_with_its_stored_shape() {
        let whole = |text: &str| {
            RuleChild::Rule(Rule::new(
                MatchableField::Artist,
                Comparison::Is,
                Some(RuleValue::Text(text.to_owned())),
            ))
        };
        let stored = RootBox::new(RuleBox::new(Combine::Any).with_children(vec![
            whole("a"),
            RuleChild::Box(RuleBox::new(Combine::All).with_children(vec![whole("inner")])),
            whole("c"),
        ]));
        let tree =
            SmartPlaylistTree::new(stored).with_unreadable(vec![unreadable_at(Vec::new(), 1)]);

        let draft = SmartDraft::of_list(PlaylistId("spl-x".to_owned()), "X".to_owned(), &tree);

        assert_eq!(
            shape(&draft.root),
            vec!["rule", "unreadable", "box", "rule"]
        );
        assert_eq!(draft.rule_count(), 3);
    }

    // --- The row: field changes, typed wells, live and committed trees -----

    /// The one Rule a tree spells, panicking when it does not spell exactly
    /// one.
    fn the_rule(tree: &RootBox) -> &Rule {
        let [RuleChild::Rule(rule)] = tree.children() else {
            panic!("expected exactly one Rule, got {:?}", tree.children());
        };
        rule
    }

    #[test]
    fn a_field_change_keeps_a_needle_the_new_field_also_takes() {
        let mut row = a_draft(
            RuleValue::Text("rock".to_owned()),
            MatchableField::Genre,
            Comparison::Contains,
        );

        row.choose_field(MatchableField::Album);

        assert_eq!(row.comparison, Comparison::Contains);
        assert_eq!(row.value, RuleValueDraft::Text("rock".to_owned()));
        assert_eq!(
            row.committed,
            Some(RuleValue::Text("rock".to_owned())),
            "the same widget idea keeps both the buffer and its commit"
        );
        assert_eq!(row.value(), Ok(Some(RuleValue::Text("rock".to_owned()))));
    }

    #[test]
    fn a_field_change_rebuilds_the_value_when_the_widget_kind_changes() {
        let mut row = a_draft(
            RuleValue::Number(1975),
            MatchableField::Year,
            Comparison::EqualTo,
        );

        row.choose_field(MatchableField::Duration);

        assert_eq!(
            row.comparison,
            Comparison::EqualTo,
            "Duration takes `is equal to` too, so the comparison survives"
        );
        assert_eq!(
            row.value,
            RuleValueDraft::Duration {
                hours: String::new(),
                minutes: String::new(),
                seconds: String::new(),
                exact_millis: None,
            },
            "a number cannot survive as a duration"
        );
        assert_eq!(row.committed, None);
        assert_eq!(row.value(), Err(NEEDS_A_VALUE.to_owned()));
    }

    #[test]
    fn is_not_missing_spells_is_missing_beside_the_not_flag() {
        let mut row = RuleDraft::blank();
        row.choose_field(MatchableField::Genre);
        row.choose_comparison(Comparison::IsMissing, Some(true));
        assert_eq!(row.value, RuleValueDraft::NoValue);

        let mut draft = SmartDraft::new();
        draft.root.children = vec![ChildDraft::Rule(row)];
        let tree = draft.to_tree().expect("`is not missing` is a whole test");
        let rule = the_rule(&tree);

        assert_eq!(rule.comparison(), Comparison::IsMissing);
        assert!(rule.is_negated());
        assert_eq!(rule.value(), None, "the value column stays NULL");
    }

    #[test]
    fn an_absence_row_draws_no_value_even_when_a_buffer_strayed() {
        let mut row = a_draft(
            RuleValue::Text("rock".to_owned()),
            MatchableField::Genre,
            Comparison::IsMissing,
        );
        row.negated = true;

        assert!(row.value_widgets().is_empty());
        assert_eq!(
            row.value(),
            Ok(None),
            "an absence test stores no value, whatever the buffer holds"
        );
        assert!(row.commit_live(), "the absence test is already whole");
    }

    #[test]
    fn typing_moves_the_live_tree_but_not_the_counted_one() {
        let mut row = a_draft(
            RuleValue::Text("rock".to_owned()),
            MatchableField::Title,
            Comparison::Contains,
        );
        row.settle();
        let mut draft = SmartDraft::new();
        draft.root.children = vec![ChildDraft::Rule(row)];
        assert_eq!(
            the_rule(&draft.committed_tree().expect("the commit is whole")).value(),
            Some(&RuleValue::Text("rock".to_owned()))
        );

        let ChildDraft::Rule(row) = &mut draft.root.children[0] else {
            panic!("the row is a Rule");
        };
        row.value = RuleValueDraft::Text("jazz".to_owned());
        row.settle();
        assert_eq!(
            draft.committed_tree().unwrap_err(),
            vec![NEEDS_A_VALUE.to_owned()],
            "a keystroke lands in the buffer only"
        );
        assert_eq!(
            the_rule(&draft.to_tree().expect("the buffers are whole")).value(),
            Some(&RuleValue::Text("jazz".to_owned())),
            "Save reads the buffers"
        );

        let ChildDraft::Rule(row) = &mut draft.root.children[0] else {
            panic!("the row is a Rule");
        };
        assert!(row.commit_live());
        assert_eq!(
            the_rule(&draft.committed_tree().expect("the commit landed")).value(),
            Some(&RuleValue::Text("jazz".to_owned())),
            "Enter is what moves the counted shape"
        );
    }

    #[test]
    fn a_number_well_trims_but_refuses_what_is_not_whole() {
        let mut row = a_draft(
            RuleValue::Number(1975),
            MatchableField::Year,
            Comparison::GreaterThan,
        );

        row.value = RuleValueDraft::Number("  1975 ".to_owned());
        assert_eq!(row.value(), Ok(Some(RuleValue::Number(1975))));
        row.value = RuleValueDraft::Number("1975a".to_owned());
        assert_eq!(row.value(), Err(UNREADABLE_VALUE.to_owned()));
        row.value = RuleValueDraft::Number("   ".to_owned());
        assert_eq!(row.value(), Err(NEEDS_A_VALUE.to_owned()));
    }

    #[test]
    fn a_day_window_reads_a_whole_number_of_days_and_nothing_else() {
        let mut row = RuleDraft::blank();
        row.choose_field(MatchableField::DateAdded);
        row.choose_comparison(Comparison::InLast, None);
        assert_eq!(row.value_widgets(), &[ValueWidget::DateWindow]);

        for (text, expected) in [
            ("7", RuleValue::Days(7)),
            (" 30 ", RuleValue::Days(30)),
            ("0", RuleValue::Days(0)),
            ("365", RuleValue::Days(365)),
        ] {
            row.value = RuleValueDraft::Days(text.to_owned());
            assert_eq!(row.value(), Ok(Some(expected)), "{text:?}");
        }
        for text in ["", " ", " -3", "7.5", "seven", "4294967296"] {
            row.value = RuleValueDraft::Days(text.to_owned());
            let expected = if text.trim().is_empty() {
                NEEDS_A_VALUE
            } else {
                UNREADABLE_VALUE
            };
            assert_eq!(row.value(), Err(expected.to_owned()), "{text:?}");
        }
    }

    #[test]
    fn a_duration_well_reads_whole_seconds_and_refuses_anything_finer() {
        let mut row = RuleDraft::blank();
        row.choose_field(MatchableField::Duration);
        row.choose_comparison(Comparison::EqualTo, None);

        row.value = RuleValueDraft::Duration {
            hours: "1".to_owned(),
            minutes: "2".to_owned(),
            seconds: "3".to_owned(),
            exact_millis: None,
        };
        assert_eq!(row.value(), Ok(Some(RuleValue::DurationMillis(3_723_000))));
        row.value = RuleValueDraft::Duration {
            hours: String::new(),
            minutes: "30".to_owned(),
            seconds: String::new(),
            exact_millis: None,
        };
        assert_eq!(
            row.value(),
            Ok(Some(RuleValue::DurationMillis(1_800_000))),
            "an empty well reads as zero"
        );
        // A fraction is refused rather than rounded: the wells are whole
        // seconds, and a stored millisecond value keeps its exact count in
        // the draft until a well is edited.
        row.value = RuleValueDraft::Duration {
            hours: "0".to_owned(),
            minutes: "0".to_owned(),
            seconds: "1.0005".to_owned(),
            exact_millis: None,
        };
        assert_eq!(row.value(), Err(UNREADABLE_VALUE.to_owned()));
        row.value = RuleValueDraft::Duration {
            hours: "0".to_owned(),
            minutes: "0".to_owned(),
            seconds: "3.456".to_owned(),
            exact_millis: None,
        };
        assert_eq!(row.value(), Err(UNREADABLE_VALUE.to_owned()));
        row.value = RuleValueDraft::Duration {
            hours: String::new(),
            minutes: String::new(),
            seconds: String::new(),
            exact_millis: None,
        };
        assert_eq!(row.value(), Err(NEEDS_A_VALUE.to_owned()));
    }

    #[test]
    fn a_history_date_answers_is_missing_with_no_value_control() {
        for field in [MatchableField::LastPlayed, MatchableField::DateAdded] {
            let mut row = RuleDraft::blank();
            row.choose_field(field);
            row.choose_comparison(Comparison::IsMissing, Some(false));

            assert!(row.value_widgets().is_empty(), "{field:?} draws no value");
            assert_eq!(row.value(), Ok(None));

            let mut draft = SmartDraft::new();
            draft.root.children = vec![ChildDraft::Rule(row)];
            let tree = draft.to_tree().expect("`is missing` is a whole test");
            assert_eq!(the_rule(&tree).field(), field);
            assert_eq!(the_rule(&tree).comparison(), Comparison::IsMissing);
            assert_eq!(the_rule(&tree).value(), None);
        }
    }

    // --- The save gate: every block, each at its own slot -------------------

    #[test]
    fn the_save_gate_names_every_blocking_row_in_tree_order() {
        let mut draft = SmartDraft::new();
        draft.root.children = vec![
            ChildDraft::Rule(RuleDraft::blank()),
            ChildDraft::Unreadable(unreadable_at(Vec::new(), 1)),
        ];

        let problems = draft.problems();
        assert_eq!(problems.len(), 2);
        assert!(problems[0].at(&[], 0));
        assert_eq!(problems[0].reason, NEEDS_A_FIELD);
        assert!(problems[1].at(&[], 1));
        assert_eq!(problems[1].reason, UNREADABLE_BLOCK_REASON);
        assert_eq!(
            draft.to_tree().unwrap_err(),
            vec![NEEDS_A_FIELD.to_owned(), UNREADABLE_BLOCK_REASON.to_owned()],
            "Save reports the rows in the order the listener sees them"
        );
    }

    #[test]
    fn a_draft_with_no_rows_refuses_the_empty_tree() {
        let draft = SmartDraft {
            id: None,
            name: String::new(),
            root: BoxDraft::empty(Combine::All),
        };

        assert!(draft.problems().is_empty(), "there is no row to blame");
        assert_eq!(
            draft.to_tree(),
            Err(vec!["Add a rule to save this list.".to_owned()])
        );
        assert_eq!(
            draft.committed_tree(),
            Err(vec!["Add a rule to save this list.".to_owned()])
        );
    }

    #[test]
    fn the_unreadable_block_is_named_at_its_own_slot() {
        let mut draft = SmartDraft::new();
        draft.root.children = vec![ChildDraft::Unreadable(unreadable_at(Vec::new(), 0))];

        assert_eq!(
            problem_at(&draft.problems(), &[], 0),
            Some(UNREADABLE_BLOCK_REASON)
        );
        assert_eq!(problem_at(&draft.problems(), &[], 1), None);
    }
}
