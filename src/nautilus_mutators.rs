//! Grammar-aware mutators that complement libafl's built-in Nautilus mutators
//! (`NautilusRandomMutator`, `NautilusRecursionMutator`, `NautilusSpliceMutator`).
//!
//! Why these exist: libafl's random mutator picks a uniformly random *node in
//! the whole parse tree*. Our `Start` rule is dominated by the fixed
//! register/constant init — the executable body (the `(statements)+` group,
//! nonterminal `Start__g2` in the converted grammar) is one of ~69 siblings of
//! `Start`, and the init immediates and data-section constants make up most of
//! the tree's nodes. Random mutations therefore almost always land in an init
//! immediate or a constant and leave the executed body unchanged (in a 30-minute
//! run, 33 of 41 generated snippets had byte-identical bodies). The mutators
//! here counter that:
//!
//! * [`BodyMutator`] picks a random node *inside the body subtree* and
//!   regenerates it, so mutations actually change the executed program;
//! * [`RegenerateMutator`] occasionally replaces the whole input with a freshly
//!   generated tree, so entirely new bodies keep entering the corpus.

use libafl::{
    Error, HasMetadata,
    common::nautilus::grammartec::{
        context::Context,
        newtypes::{NTermId, NodeId},
        tree::Tree,
    },
    corpus::{CorpusId, Testcase},
    feedbacks::{Feedback, NautilusChunksMetadata, StateInitializer},
    generators::{
        Generator,
        nautilus::{NautilusContext, NautilusGenerator},
    },
    inputs::NautilusInput,
    mutators::{MutationResult, Mutator},
    state::HasRand,
};
use libafl_bolts::{Named, rands::Rand};
use std::borrow::Cow;

/// Name of the statement-list nonterminal: the `(statements)+` group of the
/// `Start` rule, as named by `tools/g4_to_nautilus.py` (`<rulename>__g<k>`).
/// Resolved once at startup; a renamed group fails fast with libafl's
/// "no such nonterminal" panic.
const BODY_NT: &str = "Start__g2";

/// The whole input is regenerated from scratch on average every 1/N mutations.
const REGENERATE_EVERY: u64 = 16;

/// Mutates a random node inside the program body (the `Start__g2` statement
/// list) instead of anywhere in the tree: picks a random node among all body
/// subtrees and regenerates that node's subtree if its nonterminal has more
/// than one possible rule (the same check libafl's random mutator applies).
pub struct BodyMutator<'a> {
    ctx: &'a Context,
    body_nt: NTermId,
}

impl<'a> BodyMutator<'a> {
    /// Creates the mutator for the bundled grammar; panics at startup if the
    /// grammar has no `Start__g2` nonterminal.
    pub fn new(context: &'a NautilusContext) -> Self {
        Self::with_body_nt(context, BODY_NT)
    }

    /// Creates the mutator with an explicit body nonterminal name (used by the
    /// tests with their own small grammar).
    pub fn with_body_nt(context: &'a NautilusContext, body_nt: &str) -> Self {
        let ctx = &context.ctx;
        Self {
            ctx,
            body_nt: ctx.nt_id(body_nt),
        }
    }
}

impl<S: HasRand> Mutator<NautilusInput, S> for BodyMutator<'_> {
    fn mutate(
        &mut self,
        state: &mut S,
        input: &mut NautilusInput,
    ) -> Result<MutationResult, Error> {
        let rand = state.rand_mut();
        // All nodes of all body subtrees: every node whose rule's nonterminal
        // is the statement list, plus every node below it.
        let mut candidates: Vec<NodeId> = Vec::new();
        for (i, rule) in input.tree.rules.iter().enumerate() {
            if self.ctx.get_nt(rule) == self.body_nt {
                let size = input.tree.subtree_size(NodeId::from(i));
                candidates.extend((0..size).map(|k| NodeId::from(i + k)));
            }
        }
        let Some(&n) = rand.choose(&candidates) else {
            return Ok(MutationResult::Skipped); // no body in this tree
        };
        let nterm = self.ctx.get_rule(input.tree.get_rule_id(n)).nonterm();
        if !self.ctx.check_if_nterm_has_multiple_possiblities(&nterm) {
            return Ok(MutationResult::Skipped);
        }
        // Regenerate the chosen node's subtree (same mechanics as libafl's
        // mut_random, but at our body-restricted node), then splice the
        // prefix/replacement/postfix back into one rule vector.
        let len = self.ctx.get_random_len_for_nt(&nterm);
        let tmp = {
            let tree = &input.tree;
            let mut repl = Tree::from_rule_vec(Vec::new(), self.ctx);
            repl.generate_from_nt(rand, nterm, len, self.ctx);
            let mutation = tree.mutate_replace_from_tree(n, &repl, NodeId::from(0));
            let mut tmp = Vec::with_capacity(
                mutation.prefix.len() + mutation.repl.len() + mutation.postfix.len(),
            );
            tmp.extend_from_slice(mutation.prefix);
            tmp.extend_from_slice(mutation.repl);
            tmp.extend_from_slice(mutation.postfix);
            tmp
        };
        input.tree = Tree::from_rule_vec(tmp, self.ctx);
        Ok(MutationResult::Mutated)
    }

    fn post_exec(&mut self, _state: &mut S, _new_corpus_id: Option<CorpusId>) -> Result<(), Error> {
        Ok(())
    }
}

impl Named for BodyMutator<'_> {
    fn name(&self) -> &Cow<'static, str> {
        static NAME: Cow<'static, str> = Cow::Borrowed("BodyMutator");
        &NAME
    }
}

/// Occasionally (on average every [`REGENERATE_EVERY`] mutations) replaces the
/// whole input with a freshly generated parse tree, so that even after the
/// corpus converges, entirely new programs are explored.
pub struct RegenerateMutator<'a> {
    ctx: &'a NautilusContext,
}

impl<'a> RegenerateMutator<'a> {
    /// Creates the mutator.
    pub fn new(context: &'a NautilusContext) -> Self {
        Self { ctx: context }
    }
}

impl<S: HasRand> Mutator<NautilusInput, S> for RegenerateMutator<'_> {
    fn mutate(
        &mut self,
        state: &mut S,
        input: &mut NautilusInput,
    ) -> Result<MutationResult, Error> {
        // `below` takes a NonZero; the modulo-style draw is fine here because
        // the bias is irrelevant for a 1-in-N chance.
        let every = std::num::NonZero::new(REGENERATE_EVERY as usize).unwrap();
        if state.rand_mut().below(every) != 0 {
            return Ok(MutationResult::Skipped);
        }
        let generated = NautilusGenerator::new(self.ctx).generate(state)?;
        input.tree = generated.tree;
        Ok(MutationResult::Mutated)
    }

    fn post_exec(&mut self, _state: &mut S, _new_corpus_id: Option<CorpusId>) -> Result<(), Error> {
        Ok(())
    }
}

impl Named for RegenerateMutator<'_> {
    fn name(&self) -> &Cow<'static, str> {
        static NAME: Cow<'static, str> = Cow::Borrowed("RegenerateMutator");
        &NAME
    }
}

/// Collects the parse trees of interesting inputs into the state's
/// [`NautilusChunksMetadata`] chunk store, which the splice mutator
/// (`NautilusSpliceMutator`) recombines. Never marks inputs interesting.
///
/// This is libafl's `NautilusFeedback` without its `load_input_into` call:
/// that call fails with "The testcase is not associated with an id" when
/// `append_metadata` runs during `add_input` (initial seeds), before the
/// testcase has a corpus id. The input is already inside the testcase, so we
/// clone it from there directly.
pub struct ChunksFeedback<'a> {
    ctx: &'a Context,
}

impl<'a> ChunksFeedback<'a> {
    /// Creates the feedback; `context` is the grammar context.
    pub fn new(context: &'a NautilusContext) -> Self {
        Self { ctx: &context.ctx }
    }
}

impl<S> StateInitializer<S> for ChunksFeedback<'_> {}

impl Named for ChunksFeedback<'_> {
    fn name(&self) -> &Cow<'static, str> {
        static NAME: Cow<'static, str> = Cow::Borrowed("ChunksFeedback");
        &NAME
    }
}

impl<EM, OT, S> Feedback<EM, NautilusInput, OT, S> for ChunksFeedback<'_>
where
    S: HasMetadata,
{
    fn append_metadata(
        &mut self,
        state: &mut S,
        _manager: &mut EM,
        _observers: &OT,
        testcase: &mut Testcase<NautilusInput>,
    ) -> Result<(), Error> {
        // The seed path always supplies both; anything else is a lifecycle bug
        // and must surface as an error, not a silent skip or a panic.
        let Some(input) = testcase.input() else {
            return Err(Error::illegal_state(
                "ChunksFeedback: testcase has no resident input; cannot collect splice chunks",
            ));
        };
        let Some(meta) = state.metadata_map_mut().get_mut::<NautilusChunksMetadata>() else {
            return Err(Error::illegal_state(
                "ChunksFeedback: NautilusChunksMetadata not in the state; cannot collect splice chunks",
            ));
        };
        meta.cks.add_tree(input.tree.clone(), self.ctx);
        Ok(())
    }

    fn last_result(&self) -> Result<bool, Error> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libafl::{generators::Generator, state::NopState};
    use libafl_bolts::rands::StdRand;

    /// A tiny grammar: a fixed header, a recursive statement list (the "body",
    /// named like the real grammar's group), and a fixed footer. `a`/`b` are
    /// the statement alternatives.
    fn test_grammar() -> NautilusContext {
        NautilusContext::new(
            256,
            &[
                vec!["Start".to_string(), "{Hdr}{Body}{Ftr}".to_string()],
                vec!["Hdr".to_string(), "hdr\n".to_string()],
                vec!["Ftr".to_string(), "ftr\n".to_string()],
                vec!["Body".to_string(), "{Stm}".to_string()],
                vec!["Body".to_string(), "{Stm}{Body}".to_string()],
                vec!["Stm".to_string(), "a\n".to_string()],
                vec!["Stm".to_string(), "b\n".to_string()],
            ],
        )
    }

    fn state(seed: u64) -> NopState<NautilusInput> {
        let mut state = NopState::<NautilusInput>::new();
        *state.rand_mut() = StdRand::with_seed(seed);
        state
    }

    fn generate_input(ctx: &NautilusContext, state: &mut NopState<NautilusInput>) -> NautilusInput {
        NautilusGenerator::new(ctx).generate(state).unwrap()
    }

    fn unparse(ctx: &NautilusContext, input: &NautilusInput) -> String {
        let mut bytes = Vec::new();
        input.unparse(ctx, &mut bytes);
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn body_mutator_only_touches_the_body() {
        let ctx = test_grammar();
        let mut state = state(7);
        let mut input = generate_input(&ctx, &mut state);
        // Sanity: the generated program has the fixed header and footer.
        let text = unparse(&ctx, &input);
        assert!(
            text.starts_with("hdr\n") && text.ends_with("ftr\n"),
            "{text}"
        );

        let mut mutator = BodyMutator::with_body_nt(&ctx, "Body");
        // Mutate repeatedly; every result must keep header and footer intact
        // (only the body may change) and stay a valid program. A single
        // mutation may regenerate identical text, so no per-step text change
        // is asserted here.
        for _ in 0..50 {
            let result = mutator.mutate(&mut state, &mut input).unwrap();
            if result == MutationResult::Mutated {
                let after = unparse(&ctx, &input);
                assert!(
                    after.starts_with("hdr\n") && after.ends_with("ftr\n"),
                    "{after}"
                );
            }
        }
    }

    #[test]
    fn body_mutator_changes_the_body_eventually() {
        let ctx = test_grammar();
        let mut state = state(11);
        let mut input = generate_input(&ctx, &mut state);
        let mut mutator = BodyMutator::with_body_nt(&ctx, "Body");
        let before = unparse(&ctx, &input);
        // Keep mutating until the unparsed program actually differs (a single
        // mutation can regenerate identical text in this tiny grammar).
        let mut changed = false;
        for _ in 0..500 {
            let _ = mutator.mutate(&mut state, &mut input).unwrap();
            if unparse(&ctx, &input) != before {
                changed = true;
                break;
            }
        }
        assert!(changed, "body never changed in 500 mutations");
    }

    #[test]
    fn chunks_feedback_collects_trees_without_a_corpus_id() {
        let ctx = test_grammar();
        let mut state = state(5);
        let dir = std::env::temp_dir().join(format!(
            "chunks_test_{}_{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        state.metadata_map_mut().insert(NautilusChunksMetadata::new(
            dir.to_string_lossy().into_owned(),
        ));
        let input = generate_input(&ctx, &mut state);
        // A testcase without any corpus id, exactly as during add_input(seeds):
        // this must not fail with "not associated with an id".
        let mut testcase = Testcase::new(input);
        let mut fb = ChunksFeedback::new(&ctx);
        fb.append_metadata(&mut state, &mut (), &(), &mut testcase)
            .unwrap();
        let meta = state
            .metadata_map()
            .get::<NautilusChunksMetadata>()
            .unwrap();
        assert_eq!(meta.cks.trees(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chunks_feedback_errors_on_missing_input_or_metadata() {
        let ctx = test_grammar();
        let mut state = state(6);
        let dir = std::env::temp_dir().join(format!(
            "chunks_test_{}_{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        state.metadata_map_mut().insert(NautilusChunksMetadata::new(
            dir.to_string_lossy().into_owned(),
        ));
        let mut fb = ChunksFeedback::new(&ctx);

        // No resident input: a descriptive error, not a silent skip.
        let mut empty = Testcase::<NautilusInput>::new(NautilusInput::empty());
        *empty.input_mut() = None;
        let err = fb
            .append_metadata(&mut state, &mut (), &(), &mut empty)
            .unwrap_err();
        assert!(
            err.to_string().contains("no resident input"),
            "unexpected error: {err}"
        );

        // Missing chunk metadata: a descriptive error, not a panic.
        let input = generate_input(&ctx, &mut state);
        let mut testcase = Testcase::new(input);
        let mut bare_state = NopState::<NautilusInput>::new();
        *bare_state.rand_mut() = StdRand::with_seed(7);
        let err = fb
            .append_metadata(&mut bare_state, &mut (), &(), &mut testcase)
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("NautilusChunksMetadata not in the state"),
            "unexpected error: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn regenerate_mutator_produces_fresh_valid_programs() {
        let ctx = test_grammar();
        let mut state = state(3);
        let mut input = generate_input(&ctx, &mut state);
        let mut mutator = RegenerateMutator::new(&ctx);
        // With 1/16 probability per call, 500 calls must hit at least once.
        let mut regenerated = 0;
        for _ in 0..500 {
            if mutator.mutate(&mut state, &mut input).unwrap() == MutationResult::Mutated {
                regenerated += 1;
                let text = unparse(&ctx, &input);
                assert!(
                    text.starts_with("hdr\n") && text.ends_with("ftr\n"),
                    "{text}"
                );
            }
        }
        assert!(regenerated > 0, "never regenerated in 500 tries");
    }
}
