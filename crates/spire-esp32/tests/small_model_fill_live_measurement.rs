// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Stage 1 of `docs/small-model-fill-plan.md`: does a **bounded** per-unit context lose anything?
//!
//! The plan's claim is that a unit's fill context is a *deterministic transcription of its slice of the
//! graph* rather than a retrieval problem — so the whole composition YAML and the full framework prose
//! can be replaced by the unit's own stanza, its contract header, the APIs it wraps and the user's
//! words. What that buys is a prompt a small window can hold; what it risks is dropping a fact the fill
//! cannot recover. This file measures both halves.
//!
//! [`the_bounded_request_is_smaller_and_keeps_every_fixed_fact`] is the deterministic half: it builds
//! the same application `idf_component_edit_tests` builds, assembles **arm A** (`unit_edit_request`, the
//! full request) and **arm B** (`unit_fill_request`, the bounded one), and asserts B is smaller and still
//! carries the facts that decide whether the code compiles — the class, the message type, the peer and
//! its message, the wrapped component, and the user's instruction.
//!
//! [`the_bounded_request_loses_nothing_on_the_real_model`] is the live half: it sends both prompts to the
//! configured model and reports the provider's own `prompt_tokens` / `completion_tokens`, the
//! first-attempt `cpp_syntax_check` verdict and the collapse signature. It is `#[ignore]` so a plain
//! `cargo test` never spends a call. An arm the provider *refuses* — an on-device window smaller than the
//! full request — is reported as `refused=` and does not stop the other arm from being measured, because
//! "the full request does not fit" is one of the answers this harness is asked for.
//!
//! [`the_compile_gate_judges_the_filled_source`] is the gold standard, offline: it exercises the gate the
//! live measurement uses and proves it can say *no* — the scaffold's own source builds and its own test
//! passes, an invented type (which `cpp_syntax_check` accepts) does not compile, a source that builds but
//! aborts when the binary starts does not pass, and a source that **compiles and passes while
//! re-declaring the contract** (a second `class AirQuality`, or a `#pragma once` written into the `.cpp`)
//! implements nothing and is refused for that. Without those controls, a `compiled=` in the live report
//! would be a claim nothing had earned.
//!
//! The live half runs that same gate on every answer: the reply is written where both requests say the code
//! belongs (`components/<unit>/src/<unit>.cpp`), built with `cmake --build --clean-first` and run with
//! `ctest`. That is the check `cpp_syntax_check` is only the **floor** of — tree-sitter sees neither a
//! missing include nor an invented type name, which is precisely how a small model's reply fails a build.
//! An answer the gate refuses is asked **once more** with the refusal's own sentence appended
//! ([`retry_prompt`]), so "a second turn fixes it" is measured rather than assumed, and the retry's verdict
//! is counted apart from the first attempt's.
//!
//! ```text
//! SPIRE_APP_NAME=spire-esp32 cargo test -p spire-esp32 \
//!     --test small_model_fill_live_measurement -- --ignored --nocapture
//! ```
//!
//! Knobs: `SPIRE_FILL_RUNS` (samples per arm, default 2), `SPIRE_FILL_URL` and `SPIRE_FILL_MODEL`
//! (override the configured endpoint/model — what points this at a local 27B),
//! `SPIRE_FILL_PROVIDER` (`apple_foundation_models` runs both arms against the on-device helper,
//! named by `SPIRE_FILL_URL`, with no key at all — the Stage 3 comparison), and
//! `SPIRE_FILL_ANSWER_DIR` (keep every reply, the gate's transcript and each refusal's sentence on
//! disk — the bytes a `compiled=0/6` is a verdict about; a retry is kept as `*.retry.cpp` beside the
//! `*.cpp` it was asked to correct).

mod common;

use common::gate_is_runnable;

use spire_core::subsystems::llm::llm::{LlmActor, LlmModelRole, LlmProvider};
use spire_esp32::build::application_spec::{examples, parse_spec};
use spire_esp32::build::generic_helpers::{
    cpp_syntax_check, describe_collapse, estimate_tokens, strip_code_block_as_file,
};
use spire_esp32::build::idf_projects::{
    add_component, application_scaffold, build_host_test, fold_inline_class, library_scaffold,
    normalize_filled_cxx, redeclared_contract, run_host_test_binary, unit_edit_request,
    unit_fill_request, ComponentKind,
};
use spire_esp32::build::ScaffoldFile;
use std::path::{Path, PathBuf};

/// The unit under test: an actor that wraps a library component and posts to a peer. It is the
/// canonical actor of the worked example, and the one `idf_component_edit_tests` edits.
const UNIT: &str = "air_quality";

/// A believable instruction — the one thing in the prompt the design cannot supply.
const INSTRUCTION: &str =
    "Average the PM2.5 readings over a minute and post the verdict to the view actor.";

/// Scaffold a `PM25_METER` application beside a library that carries the component `air_quality` uses,
/// exactly as `idf_component_edit_tests::UnitSeam` does — so what this measures is the request the
/// product builds, not a hand-written approximation of it.
fn fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().expect("temp root");
    let root = tmp.path().to_path_buf();

    let sensors = root.join("sensors");
    let library = library_scaffold("sensors", &[]).expect("the library scaffolds");
    write_files(&sensors, &library.files);
    add_component(&sensors, "rolling_average", ComponentKind::Library, "")
        .expect("the library gains the component the unit uses");

    let spec = parse_spec(examples::PM25_METER).expect("PM25_METER parses");
    let application = application_scaffold("pm25-meter", &[], "../sensors", Some(&spec))
        .expect("the application scaffolds");
    let app = root.join("pm25-meter");
    write_files(&app, &application.files);
    (tmp, app)
}

/// Write a scaffold's files out under `root`, as `idf_apply_design` does.
fn write_files(root: &Path, files: &[ScaffoldFile]) {
    for file in files {
        let path = root.join(&file.path);
        std::fs::create_dir_all(path.parent().expect("a path has a parent")).expect("create dir");
        std::fs::write(&path, &file.content).expect("write file");
    }
}

/// Where a unit's answer belongs: the source `components/<ident>/src/<ident>.cpp`.
///
/// Both requests say so in as many words — "the header is the contract and the source is the code …
/// every definition belongs in `components/<ident>/src/<ident>.cpp`" — so this is the file a reply is
/// claiming to be, and the only one the gate should be handed.
fn unit_source_path(app: &Path, unit: &str) -> PathBuf {
    app.join("components")
        .join(unit)
        .join("src")
        .join(format!("{unit}.cpp"))
}

/// Where a unit's **contract** lives: `components/<ident>/include/<ident>.hpp`.
///
/// The fold reads it, and reads nothing else: the header says which members may appear in the class an
/// answer declared, so it is the only file that can answer "is this state the unit's or the fill's".
fn unit_header_path(app: &Path, unit: &str) -> PathBuf {
    app.join("components")
        .join(unit)
        .join("include")
        .join(format!("{unit}.hpp"))
}

/// What a unit's own host test said about one answer.
///
/// Three outcomes, not two: the gate has two legs and they fail differently. A source that does not
/// **compile** never reaches `ctest`, while one that compiles may still fail the unit's test — and
/// collapsing those into one `bool` is what lets "the build failed" be reported as "the test failed",
/// the same conflation the two separate entry points exist to prevent.
///
/// And a third leg the two do not cover, recorded because Stage 4b found it: an answer that **re-declares
/// the contract** compiles and passes while implementing nothing. `compiled && passed` is necessary and
/// not sufficient, so [`redeclared_contract`] says whether the source is the unit at all.
struct AnswerGate {
    compiled: bool,
    passed: bool,
    seconds: f64,
    /// The compiler's or `ctest`'s own words — the diagnosis a bare `false` throws away.
    output: String,
    /// Why the source is not the unit's source (`#pragma once`, a re-declared class, no include) — the
    /// shape its answer cannot be. `None` when it has the scaffold's shape.
    redeclared: Option<String>,
    /// Whether the bytes the gate built were **not** the bytes the model sent: the class the answer
    /// declared inline was folded into out-of-line definitions first
    /// ([`fold_inline_class`]). Kept beside `implemented` because "the model fills the unit" and "the
    /// model fills the unit once its class is moved" are different findings, and merging them would
    /// report a repair as a capability.
    folded: bool,
    /// Whether the **seam's own** repair ([`normalize_filled_cxx`]) changed the answer before the gate
    /// saw it — the unit's own include, `override` off a definition, the namespace around it. Counted
    /// apart from `folded` for the same reason: a fill that lands through the normalizer is a different
    /// claim from one that landed on its own, and only this column can say which a number came from.
    normalised: bool,
    /// Why the fold could not move the answer — state the header does not declare, a body that is still
    /// a `TODO`, no class at all. `Some` with `compiled`/`passed` true is the interesting case: the
    /// answer builds, passes, and implements nothing.
    fold_refusal: Option<String>,
}

impl AnswerGate {
    /// The full verdict: it compiled, its test passed, and the file is the unit rather than a second one.
    fn ok(&self) -> bool {
        self.compiled && self.passed && self.redeclared.is_none()
    }

    /// One line on the fold, for a report that has to say whether a rate came through the repair.
    fn fold_line(&self) -> String {
        if self.folded {
            "folded=yes".to_string()
        } else if let Some(why) = &self.fold_refusal {
            format!("folded=refused ({why})")
        } else {
            "folded=nothing-to-do".to_string()
        }
    }

    /// The same line, with the **seam's** repair beside it when it touched the bytes: an answer that
    /// compiled only after `normalize_filled_cxx` gave it its own include is not an answer that arrived
    /// in the shape the unit wanted, and a report that left it out would count a repair as a capability.
    fn repair_line(&self) -> String {
        if self.normalised {
            format!("{} normalised=yes", self.fold_line())
        } else {
            self.fold_line()
        }
    }
}

/// Write one answer down as the unit's source and let the unit's own host test judge it.
///
/// The gate compiles the **tree it is handed**, so the only honest way to ask "does this compile" is to
/// put the bytes where the prompt said they go and build. A failed build is returned with
/// `compiled: false` rather than as `Err`: an answer failing the gate is the measurement, and a caller
/// that turned it into a panic would have to catch the panic to report it.
///
/// Before it writes, the **fold** runs: an answer that re-declares the contract is moved into
/// out-of-line definitions when the move is mechanical, and left exactly as it arrived when it is not.
/// Either way the gate judges *one* tree and reports which — so `implemented=` never quietly includes a
/// repair without `folded=` beside it.
async fn gate_answer(app: &Path, unit: &str, answer: &str) -> AnswerGate {
    let started = std::time::Instant::now();
    let source = unit_source_path(app, unit);
    // **The seam's repairs run first**, because the gate has to judge the bytes the seam would write:
    // `normalize_filled_cxx` is what a fill passes through on its way to disk (the include path, a
    // reverted namespace, and — since Stage 7 — the unit's own header, `override` on an out-of-line
    // definition, and the namespace around definitions that were written outside it). A gate fed the raw
    // reply measures an answer that never exists in the tree.
    let replaced = normalize_filled_cxx(&format!("components/{unit}/src/{unit}.cpp"), answer);
    let normalised = replaced != answer;
    let answer = replaced.as_str();
    let (written, folded, fold_refusal) = match std::fs::read_to_string(unit_header_path(app, unit))
    {
        Ok(header) => match fold_inline_class(unit, &header, answer) {
            Ok(folded_source) if folded_source != answer => (folded_source, true, None),
            Ok(_) => (answer.to_string(), false, None),
            Err(why) => (answer.to_string(), false, Some(why)),
        },
        // The fixture is broken rather than the answer, and the gate still judges the bytes it was
        // given — with the reason recorded, so a refusal here is not read as the answer's fault.
        Err(error) => (
            answer.to_string(),
            false,
            Some(format!("its header could not be read: {error}")),
        ),
    };
    std::fs::write(&source, &written).expect("write the answer as the unit's source");
    // The shape is read here, not after the build: it is a property of the bytes, and a third leg that
    // only ran on a green build would not be able to say *why* a green build was still not the answer.
    let redeclared = redeclared_contract(unit, &written);

    let build = match build_host_test(app, unit).await {
        Ok(build) => build,
        Err(error) => {
            return AnswerGate {
                compiled: false,
                passed: false,
                seconds: started.elapsed().as_secs_f64(),
                output: error,
                redeclared,
                folded,
                normalised,
                fold_refusal,
            }
        }
    };
    let seconds = started.elapsed().as_secs_f64();
    if !build.success {
        return AnswerGate {
            compiled: false,
            passed: false,
            seconds,
            output: build.output,
            redeclared,
            folded,
            normalised,
            fold_refusal,
        };
    }
    let run = match run_host_test_binary(app, unit).await {
        Ok(run) => run,
        Err(error) => {
            return AnswerGate {
                compiled: true,
                passed: false,
                seconds: started.elapsed().as_secs_f64(),
                output: error,
                redeclared,
                folded,
                normalised,
                fold_refusal,
            }
        }
    };
    AnswerGate {
        compiled: true,
        passed: run.success,
        seconds: started.elapsed().as_secs_f64(),
        output: run.output,
        redeclared,
        folded,
        normalised,
        fold_refusal,
    }
}

/// Sources that are **not** the answer — what the gate must be able to refuse.
///
/// Two classes, because the gate is two legs and a reply fails them differently: one does not compile
/// (a body naming a type nothing declares — valid C++ to tree-sitter, so `cpp_syntax_check` calls it
/// fine), the other does not build at all (an include nothing provides — the commonest way a small
/// model's reply dies).
const BROKEN_FILLS: &[(&str, &str)] = &[
    (
        "a body naming a type nothing declares — parses, cannot compile",
        r#"// SPDX-License-Identifier: GPL-3.0-or-later
#include <air_quality.hpp>

namespace {

void post_verdict(const NoSuchReading& reading) { (void)reading; }

}  // namespace
"#,
    ),
    (
        "an include nothing provides",
        r#"// SPDX-License-Identifier: GPL-3.0-or-later
#include <air_quality.hpp>
#include <does_not_exist.hpp>
"#,
    ),
];

/// A source that **compiles** and fails the unit's own test — the case that proves the second leg runs.
///
/// A static initialiser that aborts when the test binary starts. The scaffold's own cases are untouched,
/// so nothing but the test leg can see it; if this were reported as passing, `test-passed=` in the live
/// report would be measuring nothing.
const FAILING_FILL: &str = r#"// SPDX-License-Identifier: GPL-3.0-or-later
#include <air_quality.hpp>

#include <cstdlib>

namespace air_quality {

void AirQuality::on_message(const messages::Reading& message) { (void)message; }

}  // namespace air_quality

namespace {

struct AbortOnStart {
    AbortOnStart() { std::abort(); }
} abort_on_start;

}  // namespace
"#;

/// A source that **compiles and passes** while implementing nothing — the case that made this gate
/// necessary, and the one a build cannot refuse on its own.
///
/// The two Stage 3 full-request answers that `compiled && passed` both wrote `class AirQuality` at
/// global scope beside the real include: the compiler built a second, unrelated type, the unit's test
/// built the header's, and the verdict read green. So this const is that answer's shape, and it must be
/// refused *after* it builds — which is what says the third leg is the reason.
///
/// It also **defines** `on_message`, because since the scaffold moved an actor's body into its source an
/// answer that defines nothing does not link: the dead-code answer is the one that defines the header's
/// member *and* re-declares the class, so the definition it wrote to nothing and the definition the
/// linker found are two different functions that read the same.
const REDECLARED_FILL: &str = r#"// SPDX-License-Identifier: GPL-3.0-or-later
#include <air_quality.hpp>

namespace air_quality {

void AirQuality::on_message(const messages::Reading& reading) { (void)reading; }

}  // namespace air_quality

class AirQuality {
public:
    void on_message(const messages::Reading& reading) { (void)reading; }
};
"#;

/// The same re-declaring shape, **filled in** — and the reason the fold exists.
///
/// Stage 5's six bounded answers all kept the class the prompt asked them to drop, and their bodies were
/// often right. So this is that answer, with a body that does work: the fold must turn it into the unit
/// and the gate must then accept it in full. If this does not build and pass, the repair is not a repair
/// — and every `implemented=` the live run reports through the fold would be worth nothing.
///
/// The body reaches **`rolling_average_`**, the member the header holds, and declares nothing: that is the
/// one thing a fill could not write before the scaffold held what it wraps, and the one Stage 6's answers
/// were refused for. So this control is the whole contract in one file — the class the fold moves, the
/// member the header declares, and a call the wrapped header's own method satisfies.
const FOLDABLE_FILL: &str = r#"// SPDX-License-Identifier: GPL-3.0-or-later
#include <air_quality.hpp>

#include <rolling_average.hpp>

namespace air_quality {

class AirQuality final : public spire::Actor<messages::Reading> {
public:
    AirQuality(spire::ActorRef<messages::Report> view) : view_(view) {}

protected:
    void on_message(const messages::Reading& message) override {
        (void)message;
        rolling_average_.run();
        view_.send(messages::Report{});
    }

private:
    spire::ActorRef<messages::Report> view_;
};

}  // namespace air_quality
"#;

/// **The Stage 5 shape exactly**: the class declares the state *and* uses it.
///
/// Four of six bounded answers wrote this, with one difference — `rollingaverage_` for the header's
/// `rolling_average_`. With the member in the header, the fold has something to keep: the definition goes
/// out of line, the member is dropped (the header's stands), and the unit compiles, passes and implements
/// something. That is the finding Stage 6 could not reach, and the reason the scaffold now holds what it
/// wraps.
const HELD_STATE_FILL: &str = r#"// SPDX-License-Identifier: GPL-3.0-or-later
#include <air_quality.hpp>

#include <rolling_average.hpp>

namespace air_quality {

class AirQuality final : public spire::Actor<messages::Reading> {
public:
    AirQuality(spire::ActorRef<messages::Report> view) : view_(view) {}

protected:
    void on_message(const messages::Reading& message) override {
        (void)message;
        rolling_average_.run();
        view_.send(messages::Report{});
    }

private:
    spire::ActorRef<messages::Report> view_;
    rolling_average::RollingAverage rolling_average_;
};

}  // namespace air_quality
"#;

/// **What the live model actually answered** once the header held the component — the file the seam
/// repairs, byte for byte.
///
/// Both Stage 7 samples were this: `AirQuality::on_message` out of line (the class *not* repeated, which
/// is the prompt's work landing), the member the header declares (`rolling_average_`), the method that
/// header's class has (`run()`), and its own header missing along with the namespace — while `override`,
/// a class-body specifier, came along for the ride. Three mechanical defects and no content defect; each
/// has one answer, so `normalize_filled_cxx` gives it and the unit lands. Without them the same bytes are
/// `compiled=false`, which is what the first Stage 7 run measured and this control pins.
const MECHANICAL_FILL: &str = r#"#include <rolling_average.hpp>

void AirQuality::on_message(const messages::Reading& message) override {
    rolling_average_.run();
    view_.send(messages::Report());
}
"#;

///
/// This is the deterministic half of Stage 1: it runs in a plain `cargo test`, spends no network, and
/// pins the property the live measurement is about — the projection drops *bulk* (the whole composition
/// YAML and the full framework prose) and keeps *facts* (the class, the message, the peer, the wrapped
/// component, the user's words).
#[test]
fn the_bounded_request_is_smaller_and_keeps_every_fixed_fact() {
    let (_tmp, app) = fixture();

    let full = unit_edit_request(&app, UNIT, ComponentKind::Actor, INSTRUCTION)
        .expect("the full request builds");
    let bounded = unit_fill_request(&app, UNIT, ComponentKind::Actor, INSTRUCTION)
        .expect("the bounded request builds");

    let full_estimate = estimate_tokens(&full);
    let bounded_estimate = estimate_tokens(&bounded);
    eprintln!(
        "estimate: full {full_estimate} tok · bounded {bounded_estimate} tok · saved {}%",
        (full_estimate.saturating_sub(bounded_estimate)) * 100 / full_estimate.max(1)
    );
    assert!(
        bounded_estimate < full_estimate,
        "the bounded request is not smaller: bounded={bounded_estimate} tok full={full_estimate} tok"
    );

    // Not lossy: everything that decides whether the fill compiles survives the projection — including
    // the three facts Stage 3 proved a header alone does not carry: where the wrapped type lives, that
    // its methods are reached through an instance, and that an `ActorRef` is sent to rather than posted.
    for needle in [
        "class AirQuality",
        "messages::Reading",
        "`view`",
        "messages::Report",
        "rolling_average",
        // The qualified type, read from the wrapped header rather than predicted from the id.
        "rolling_average::RollingAverage",
        // …and the **member the header holds it in**, quoted from the contract: the source cannot declare
        // one, and Stage 6 measured what telling a fill to invent one costs (four of six answers declared
        // the member themselves, inside a class the fold then refused).
        "rolling_average::RollingAverage rolling_average_",
        // `ActorRef` is a value with a `send`, and a method is an instance's.
        "ref.send(message)",
        "never on the namespace",
        // The source's shape: bodies only, no second class.
        "bodies only",
        "do not re-declare the class",
        // …and a member list is the header's, not this file's.
        "cannot declare one",
        // The **deliverable** is named in the first line and the header is marked read-only: Stage 7's
        // live run showed what a prompt that never says which file the answer is costs — both answers
        // returned the header's class, byte for byte, doc comments and all, and the gate refused both.
        "Write `components/air_quality/src/air_quality.cpp`",
        "not yours to repeat",
        INSTRUCTION,
        "FRAMEWORK: `actors`",
    ] {
        assert!(
            bounded.contains(needle),
            "the bounded request lost `{needle}`:\n{bounded}"
        );
    }
    assert!(
        bounded.starts_with("Write `components/air_quality/src/air_quality.cpp`"),
        "the bounded request does not open with the file its answer is:\n{bounded}"
    );

    // …and the bulk it is allowed to drop really is gone: no whole-composition YAML.
    assert!(
        !bounded.contains("```yaml"),
        "the whole composition should not be in the bounded request:\n{bounded}"
    );
}

/// **The compile gate judges the unit's source — and it can say no.**
///
/// The live measurement reports `compiled=`/`test-passed=` for every answer the model produces; this is
/// what makes those numbers mean something. The **control** comes first: the scaffold's own source is
/// only the header include, so it is the smallest source that can compile, and if *it* did not, a broken
/// toolchain would make every case below look like detection. Then the two ways a fill fails — a source
/// that does not compile, and one that compiles but fails the unit's test — are each asserted to be
/// refused, so the gate is shown to have both legs rather than to return the same verdict twice.
#[tokio::test]
async fn the_compile_gate_judges_the_filled_source() {
    if !gate_is_runnable() {
        eprintln!("no cmake/ctest — the compile gate cannot run, so this is skipped");
        return;
    }
    let (_tmp, app) = fixture();
    let source = unit_source_path(&app, UNIT);
    let pristine = std::fs::read_to_string(&source).expect("read the scaffolded source");

    // The control. Without it, a tree that never built — or a `ctest` that fails for a reason of its own
    // — would make every case below look caught.
    let control = gate_answer(&app, UNIT, &pristine).await;
    assert!(
        control.compiled,
        "the scaffold's own source does not compile, so no verdict below is about the fill:\n{}",
        control.output
    );
    assert!(
        control.passed,
        "the scaffold's own host test does not pass, so `test-passed=` would mean nothing:\n{}",
        control.output
    );
    assert!(
        control.redeclared.is_none(),
        "the scaffold's own source is reported as re-declaring its contract — the shape check is wrong \
         about the one file that is by construction the unit: {:?}",
        control.redeclared
    );

    // The gap this gate closes, stated rather than assumed: the invented type is *valid C++* to the
    // structural check. If a future parser ever catches it, this assertion says so instead of letting the
    // case quietly stop being the one `cpp_syntax_check` misses.
    assert!(
        cpp_syntax_check(BROKEN_FILLS[0].1).ok,
        "`cpp_syntax_check` no longer accepts the invented type, so it is no longer the case that only \
         a compiler can refuse it"
    );
    for (why, broken) in BROKEN_FILLS {
        let verdict = gate_answer(&app, UNIT, broken).await;
        assert!(
            !verdict.compiled,
            "the gate accepted a source that cannot compile ({why}) — a reply that does not build would \
             be reported as one that does:\n{}",
            verdict.output
        );
    }

    // The second leg, on a source that *does* compile: a build that succeeds is not a test that passes.
    let failing = gate_answer(&app, UNIT, FAILING_FILL).await;
    assert!(
        failing.compiled,
        "the abort-on-start source was expected to compile, so the test leg had nothing to fail:\n{}",
        failing.output
    );
    assert!(
        !failing.passed,
        "the gate passed a source whose test aborts — the test leg is not being run:\n{}",
        failing.output
    );

    // The third leg, on a source that compiles **and** passes: the global-scope class the two Stage 3
    // full-request answers wrote. It builds, its test goes green, and it implements nothing — so if this
    // verdict were `ok`, `compiled && passed` would be reported as "the unit is implemented".
    let redeclaring = gate_answer(&app, UNIT, REDECLARED_FILL).await;
    assert!(
        redeclaring.compiled,
        "the re-declaring source was expected to compile, so the shape check would be doing the work \
         of a compiler:\n{}",
        redeclaring.output
    );
    assert!(
        redeclaring.passed,
        "the re-declaring source was expected to pass the unit's test — that is the whole reason \
         `compiled && passed` cannot be the verdict:\n{}",
        redeclaring.output
    );
    assert!(
        redeclaring.redeclared.is_some(),
        "the gate did not notice a second `class AirQuality` — an answer that implements nothing would \
         be reported as one that does"
    );
    assert!(
        !redeclaring.ok(),
        "the gate accepted a source that re-declares the contract instead of implementing it"
    );
    // …and the fold's own refusal is *why*: that answer's only body is `(void)reading;`, so there is no
    // code to move. A fold that moved it would hand the gate an empty definition and turn the dead-code
    // answer green, which is the defect the third leg was added for.
    assert!(
        !redeclaring.folded,
        "the empty re-declaring answer was reported as folded — an empty body is not a body to move"
    );
    assert!(
        redeclaring.fold_refusal.is_some(),
        "the fold gave no reason for leaving the empty answer where it was"
    );

    // **The repair, end to end**: the same shape with a body that does work. The fold moves it and the
    // unit's own host test — not the shape check — is what says the move was correct.
    let folded = gate_answer(&app, UNIT, FOLDABLE_FILL).await;
    assert!(
        folded.folded,
        "the fold did not move an answer that declares the class inline, so the repair is not wired in"
    );
    assert!(
        folded.compiled,
        "the folded source does not compile, so the fold's output is wrong rather than the answer:\n{}\n{}",
        folded.output,
        std::fs::read_to_string(&source).unwrap_or_default()
    );
    assert!(
        folded.passed,
        "the folded source compiles but its test fails — the bodies did not survive the move:\n{}",
        folded.output
    );
    assert!(
        folded.redeclared.is_none(),
        "the folded source is still reported as re-declaring its contract: {:?}",
        folded.redeclared
    );
    assert!(
        folded.ok(),
        "the gate refused a folded answer that compiles and passes — the repair is not a repair"
    );

    // **The Stage 5 shape, answered with the member the header declares.** Four of six bounded answers
    // wrote this — the class, the state, the call — and the only thing that refused them was a name the
    // header did not have. With the member in the header, the fold keeps the body, drops the duplicate
    // member, and the unit lands: this is the control for the scaffold's half of the fix, and if it went
    // the other way the next live run would still refuse four of six for a reason that is no longer true.
    let held = gate_answer(&app, UNIT, HELD_STATE_FILL).await;
    assert!(
        held.folded,
        "the fold refused state the header declares — `rolling_average_` is a member of \
         `include/air_quality.hpp`: {:?}",
        held.fold_refusal
    );
    assert!(
        held.compiled,
        "the folded source does not compile:\n{}\n{}",
        held.output,
        std::fs::read_to_string(&source).unwrap_or_default()
    );
    assert!(
        held.passed,
        "the folded source compiles but its test fails:\n{}",
        held.output
    );
    assert!(
        held.ok(),
        "a source that holds what the header holds, and calls it, was not accepted: {:?}",
        held.redeclared
    );
    // The member is the header's, so the folded file has exactly one definition — of the behaviour.
    let written = std::fs::read_to_string(&source).expect("read the folded answer");
    assert!(
        written.contains("rolling_average_.run();"),
        "the body did not survive the fold:\n{written}"
    );
    assert!(
        written.contains("void AirQuality::on_message("),
        "the behaviour is not defined out of line:\n{written}"
    );

    // **What the live model wrote, repaired by the seam rather than by the fold.** Stage 7's answers
    // needed no class moved and no member invented — they were the unit's bodies, out of line, with
    // three mechanical defects the spine already repairs. This control is the pair: those exact bytes
    // must compile and pass *through `normalize_filled_cxx`*, and the gate must say so.
    std::fs::write(&source, &pristine).expect("restore the scaffolded source");
    let mechanical = gate_answer(&app, UNIT, MECHANICAL_FILL).await;
    assert!(
        mechanical.normalised,
        "the seam did not touch an answer missing its own header and its namespace"
    );
    assert!(
        !mechanical.folded,
        "nothing had to be folded: the answer declares no class"
    );
    assert!(
        mechanical.compiled,
        "the repaired source does not compile, so the repair is wrong rather than the answer:\n{}\n{}",
        mechanical.output,
        std::fs::read_to_string(&source).unwrap_or_default()
    );
    assert!(
        mechanical.passed,
        "the repaired source compiles but the unit's test fails:\n{}",
        mechanical.output
    );
    assert!(
        mechanical.ok(),
        "a live answer's bodies, repaired at the seam, were still refused: {:?}",
        mechanical.redeclared
    );
    let written = std::fs::read_to_string(&source).expect("read the repaired answer");
    assert!(
        written.starts_with("#include <air_quality.hpp>"),
        "the unit's own header was not put back:\n{written}"
    );
    assert!(
        written.contains("namespace air_quality {")
            && written.contains("void AirQuality::on_message("),
        "the definitions were not moved into the unit's namespace:\n{written}"
    );

    // Leave the tree as it arrived: a failure above must not be blamed on the previous case.
    std::fs::write(&source, &pristine).expect("restore the scaffolded source");
}

/// One arm's running totals over a live sample.
struct Tally {
    name: &'static str,
    prompt_tokens: u64,
    completion_tokens: u64,
    syntax_ok: usize,
    collapsed: usize,
    calls: usize,
    refusals: usize,
    first_refusal: Option<String>,
    /// Answers the gold-standard gate was asked about. A refusal produced no answer to compile, so this —
    /// not `calls` — is the denominator the compile rate is honest against.
    gated: usize,
    compiled: usize,
    passed: usize,
    /// Answers that compiled, passed **and** were the unit rather than a second class — the only count
    /// that says a fill was implemented. Kept beside `passed` because the gap between them is exactly
    /// the dead-code answer Stage 3 found.
    implemented: usize,
    /// Of the gated answers, how many reached the gate only after the **fold** moved an inline class into
    /// out-of-line definitions. Reported apart from `implemented` on purpose: a unit filled through a
    /// mechanical repair is a different claim from one filled outright, and only this column can say
    /// which of the two a number came from.
    folded: usize,
    /// Of the gated answers, how many the **seam** repaired first — its own include, `override` off a
    /// definition, the namespace around it. Beside `folded` for the same reason.
    normalised: usize,
    /// Answers the fold refused to move, and the first reason it gave. This is the *code's* verdict on an
    /// answer, not the compiler's: state the header does not declare, or a body that is still a `TODO`.
    fold_refusals: usize,
    first_fold_refusal: Option<String>,
    /// Answers refused on the **first** attempt that were asked again with the refusal in the prompt.
    /// The plan's Stage 4 retry: one cap, so "a second turn fixes it" is measured rather than assumed.
    retried: usize,
    /// Of those, how many the gate then accepted in full.
    retry_implemented: usize,
    /// The first answer the gate refused, in one line. Kept because the rate alone cannot say *how* a fill
    /// failed: an invented type reads differently from a missing include, and that difference is the next
    /// fix to the prompt.
    first_gate_failure: Option<String>,
    answers: Vec<String>,
}

impl Tally {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            prompt_tokens: 0,
            completion_tokens: 0,
            syntax_ok: 0,
            collapsed: 0,
            calls: 0,
            refusals: 0,
            first_refusal: None,
            gated: 0,
            compiled: 0,
            passed: 0,
            implemented: 0,
            folded: 0,
            normalised: 0,
            fold_refusals: 0,
            first_fold_refusal: None,
            retried: 0,
            retry_implemented: 0,
            first_gate_failure: None,
            answers: Vec::new(),
        }
    }

    fn record(
        &mut self,
        prompt_tokens: u64,
        completion_tokens: u64,
        syntax_ok: bool,
        collapsed: bool,
        answer: String,
    ) {
        self.prompt_tokens += prompt_tokens;
        self.completion_tokens += completion_tokens;
        self.syntax_ok += usize::from(syntax_ok);
        self.collapsed += usize::from(collapsed);
        self.calls += 1;
        self.answers.push(answer);
    }

    /// A call the provider refused outright rather than answered.
    ///
    /// For the on-device model this is a result and not an accident: a prompt larger than the window
    /// is refused before a token is generated, and *whether the full request fits at all* is one of the
    /// things this harness is measuring. Recording it keeps the arm that does fit measurable.
    fn record_refusal(&mut self, error: &str) {
        self.refusals += 1;
        if self.first_refusal.is_none() {
            self.first_refusal = Some(error.to_string());
        }
    }

    /// One answer's verdict from the unit's own host test — the gold standard the plan is named for.
    ///
    /// Recorded rather than asserted: a small model's reply failing to compile is a *result*, and the
    /// point of measuring it is to report the rate, not to make the harness refuse the number it produced.
    fn record_gate(&mut self, gate: &AnswerGate) {
        self.gated += 1;
        self.compiled += usize::from(gate.compiled);
        self.passed += usize::from(gate.passed);
        self.implemented += usize::from(gate.ok());
        self.folded += usize::from(gate.folded);
        self.normalised += usize::from(gate.normalised);
        if let Some(refusal) = &gate.fold_refusal {
            self.fold_refusals += 1;
            if self.first_fold_refusal.is_none() {
                self.first_fold_refusal = Some(refusal.clone());
            }
        }
        if !gate.ok() && self.first_gate_failure.is_none() {
            self.first_gate_failure = Some(summarise_gate(gate));
        }
    }

    /// The second attempt's verdict. Counted apart, because what a retry is worth is the difference
    /// between the first pass and the second — merged into one rate, a retry that fixed nothing would
    /// read like one that fixed everything.
    fn record_retry(&mut self, gate: &AnswerGate) {
        self.retried += 1;
        self.retry_implemented += usize::from(gate.ok());
    }

    /// Whether every answer this arm produced was identical. **One answer is not a repeat** — a single
    /// sample says nothing about determinism, and reporting it as repeatable would flatter the arm that
    /// the provider refused twice.
    fn repeatable(&self) -> bool {
        self.answers.len() >= 2 && self.answers.windows(2).all(|pair| pair[0] == pair[1])
    }

    fn report(&self) -> String {
        let mut line = format!(
            "{:<11} calls={} prompt={} completion={} first-pass-syntax={}/{} collapsed={} repeatable={}",
            self.name,
            self.calls,
            self.prompt_tokens,
            self.completion_tokens,
            self.syntax_ok,
            self.calls,
            self.collapsed,
            self.repeatable(),
        );
        if self.refusals > 0 {
            line.push_str(&format!(
                "\n            refused={} ({})",
                self.refusals,
                tail(self.first_refusal.as_deref().unwrap_or("")),
            ));
        }
        if self.gated > 0 {
            line.push_str(&format!(
                "\n            gold-standard: compiled={}/{} test-passed={}/{} implemented={}/{}",
                self.compiled, self.gated, self.passed, self.gated, self.implemented, self.gated
            ));
            if self.folded > 0 || self.fold_refusals > 0 || self.normalised > 0 {
                line.push_str(&format!(
                    "\n            fold: folded={} refused={} normalised={}",
                    self.folded, self.fold_refusals, self.normalised
                ));
                if let Some(refusal) = &self.first_fold_refusal {
                    line.push_str(&format!("\n            first fold refusal: {refusal}"));
                }
            }
            if self.retried > 0 {
                line.push_str(&format!(
                    "\n            retried: {}/{} accepted on the second attempt",
                    self.retry_implemented, self.retried
                ));
            }
            if let Some(failure) = &self.first_gate_failure {
                line.push_str(&format!("\n            first gate failure: {failure}"));
            }
        }
        line
    }

    fn last_preview(&self) -> String {
        self.answers
            .last()
            .map(|answer| preview(answer))
            .unwrap_or_else(|| "(no answer)".to_string())
    }
}

/// Where to keep the live run's bytes when `SPIRE_FILL_ANSWER_DIR` is set — `None` keeps nothing.
///
/// The gate reports a verdict, and the answer that earned it dies with the fixture's temp dir, so a
/// rate of `compiled=0/6` cannot by itself be read back into *which* clause of the prompt a model got
/// wrong. Pointing this at a directory keeps, per sample, the reply (`*.cpp`), the gate's whole
/// transcript (`*.gate.txt`) and a refusal's own sentence (`*.refused.txt`) — the material a diagnosis
/// is made from. Unset, the run behaves exactly as before.
fn answer_dir() -> Option<PathBuf> {
    std::env::var("SPIRE_FILL_ANSWER_DIR")
        .ok()
        .map(|raw| raw.trim().to_string())
        .filter(|raw| !raw.is_empty())
        .map(PathBuf::from)
}

/// `A/full`, sample `2`, `cpp` → `a-full-2.cpp`: a file name, not a path carrying the arm's slash.
fn answer_name(arm: &str, sample: usize, extension: &str) -> String {
    format!(
        "{}-{sample}.{extension}",
        arm.to_lowercase().replace('/', "-")
    )
}

/// Keep one piece of a live run under `dir`. Best-effort on purpose: a diagnostic that cannot write
/// its own file must not turn the measurement into a panic, so the failure is printed and the run goes
/// on to the next sample.
fn keep(dir: &Path, name: &str, text: &str) {
    if let Err(error) = std::fs::create_dir_all(dir) {
        eprintln!("  could not create {}: {error}", dir.display());
        return;
    }
    let path = dir.join(name);
    if let Err(error) = std::fs::write(&path, text) {
        eprintln!("  could not keep {}: {error}", path.display());
    }
}

/// The first non-empty line of an answer, for a failure message that stays readable.
fn preview(answer: &str) -> String {
    answer
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .chars()
        .take(120)
        .collect()
}

/// The **end** of a message, collapsed to one line: a provider's refusal states the limit last, and the
/// first 120 characters of it are only the helper's path.
fn tail(message: &str) -> String {
    let collapsed = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let skip = collapsed.chars().count().saturating_sub(160);
    collapsed.chars().skip(skip).collect()
}

/// One line naming *how* the gate refused an answer.
///
/// `build_host_test` keeps the whole transcript — configure, every object, the link — and a report wants
/// the one line that says what was wrong with the fill. The compiler's `error:` line is that line; a
/// test failure has no such marker, so the first non-empty line of `ctest`'s output stands in.
fn summarise_gate(gate: &AnswerGate) -> String {
    // A source that builds and passes but is not the unit: the shape has its own sentence, and the build
    // transcript has nothing to say about it. When the fold also refused, *its* sentence is the one that
    // names the member or the empty body, so it leads.
    if let (true, Some(redeclared)) = (gate.compiled && gate.passed, &gate.redeclared) {
        return match &gate.fold_refusal {
            Some(refusal) => format!("not the unit, and cannot be folded: {refusal}"),
            None => format!("not the unit: {redeclared}"),
        };
    }
    let outcome = if gate.compiled {
        "compiled, test failed"
    } else {
        "does not compile"
    };
    let lines: Vec<&str> = gate
        .output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let complaint = lines
        .iter()
        .find(|line| line.contains(" error: "))
        .or_else(|| lines.iter().find(|line| line.contains("Failed")))
        .or_else(|| lines.first())
        .map(|line| line.trim())
        .unwrap_or("(no output)");
    format!(
        "{outcome}: {}",
        complaint.chars().take(200).collect::<String>()
    )
}

/// The prompt's **second turn**: the same request with the build's own refusal in it.
///
/// A small model that mis-scoped a name is not a model that cannot write the unit — it is one that was
/// not told. So the refusal is *appended* to the request rather than replacing it: what the retry has to
/// change is one clause, and everything else must stay fixed. The errors are capped, because a C++
/// template's error trace is longer than the prompt it would be added to, and a source that is not the
/// unit has no compiler error at all — its shape's sentence is the refusal.
fn retry_prompt(prompt: &str, unit: &str, gate: &AnswerGate) -> String {
    let mut refusal = String::new();
    if let Some(redeclared) = &gate.redeclared {
        refusal.push_str(redeclared);
        refusal.push('\n');
    }
    // The fold's own reason, when it had one: it names the member or the empty body, which is the one
    // thing a compiler cannot say about an answer that builds and passes while implementing nothing.
    if let Some(folded) = &gate.fold_refusal {
        refusal.push_str(folded);
        refusal.push('\n');
    }
    let mut kept = 0;
    for line in gate.output.lines() {
        let trimmed = line.trim();
        if !trimmed.contains("error:") && !trimmed.starts_with("FAIL") {
            continue;
        }
        refusal.push_str(trimmed);
        refusal.push('\n');
        kept += 1;
        if kept >= 8 {
            break;
        }
    }
    if refusal.trim().is_empty() {
        refusal.push_str("the source was not accepted, and the check gave no line for it");
    }
    format!(
        "{prompt}\n\
         ## The build refused the answer you just wrote\n\n\
         You wrote `components/{unit}/src/{unit}.cpp` and it was not kept. The check said:\n\n\
         ```text\n{refusal}```\n\n\
         Write that file **again, whole, from its first line** — the `#include` of its own header, then \
         the definitions of what the header declares, and nothing the header already declares. Answer \
         with the file and nothing else: no explanation, no apology, and no change to anything the \
         request above fixed.\n"
    )
}

fn runs() -> usize {
    std::env::var("SPIRE_FILL_RUNS")
        .ok()
        .and_then(|raw| raw.trim().parse().ok())
        .filter(|n: &usize| *n > 0)
        .unwrap_or(2)
}

/// **The bounded request loses nothing on the real model.**
///
/// Sends arm A and arm B to the configured model `SPIRE_FILL_RUNS` times each and reports, per arm: the
/// provider's own token counts, the first-attempt `cpp_syntax_check` verdict, whether a reply collapsed,
/// and whether the same prompt was answered identically every time. Where `cmake` and `ctest` are present
/// it also runs the **gold standard** on every answer — staged as the unit's source, built, and run
/// through the unit's own host test — and reports `compiled=`/`test-passed=` rather than asserting a rate,
/// because a small model's reply failing to compile is a result and not a harness fault. The assertions
/// are the Stage 1 claims: the bounded prompt is genuinely smaller on the provider's count, and it does not
/// cost first-attempt structural validity.
#[ignore = "live model: sends real completions — run explicitly with `--ignored`"]
#[tokio::test]
async fn the_bounded_request_loses_nothing_on_the_real_model() {
    let mut configs = spire_core::config::resolve_llm_configs();
    // `SPIRE_FILL_PROVIDER=apple_foundation_models` runs both arms against the on-device
    // helper instead of an HTTP endpoint — the Stage 3 comparison, and the reason the
    // backend exists. It is keyless by design, so the key skip below is the HTTP provider's
    // question only (see `LlmProvider::needs_api_key`).
    if let Ok(name) = std::env::var("SPIRE_FILL_PROVIDER") {
        let name = name.trim();
        if !name.is_empty() {
            let provider: LlmProvider =
                serde_json::from_value(serde_json::Value::String(name.to_string()))
                    .unwrap_or_else(|_| panic!("unknown SPIRE_FILL_PROVIDER `{name}`"));
            configs.base.provider = provider;
            configs.coding.provider = provider;
        }
    }
    if configs.base.provider.needs_api_key() && configs.base.api_key.is_empty() {
        eprintln!(
            "skipped: no api key in {} (SPIRE_APP_NAME=spire-esp32 points a test binary at the app's \
             config dir)",
            spire_core::config::llm_profiles_path().display()
        );
        return;
    }
    if let Ok(url) = std::env::var("SPIRE_FILL_URL") {
        let url = url.trim();
        if !url.is_empty() {
            configs.base.api_url = url.to_string();
            configs.coding.api_url = url.to_string();
        }
    }
    if let Ok(model) = std::env::var("SPIRE_FILL_MODEL") {
        let model = model.trim();
        if !model.is_empty() {
            configs.base.model = model.to_string();
            configs.coding.model = model.to_string();
        }
    }

    let (_tmp, app) = fixture();
    let full = unit_edit_request(&app, UNIT, ComponentKind::Actor, INSTRUCTION)
        .expect("the full request builds");
    let bounded = unit_fill_request(&app, UNIT, ComponentKind::Actor, INSTRUCTION)
        .expect("the bounded request builds");

    eprintln!(
        "live endpoint: {} ({})\n  fixture {UNIT} · estimate full {} tok · bounded {} tok",
        configs.coding.api_url,
        configs.coding.model,
        estimate_tokens(&full),
        estimate_tokens(&bounded),
    );

    // The gold standard, made explicit: without cmake/ctest there is no compile verdict to report, and
    // saying so is better than a silent absence of one in the table.
    let gate_runnable = gate_is_runnable();
    if gate_runnable {
        eprintln!(
            "gold standard: every answer is written to components/{UNIT}/src/{UNIT}.cpp, built with \
             `cmake --build --clean-first`, then run with ctest"
        );
    } else {
        eprintln!("gold standard: skipped — cmake/ctest are not on PATH");
    }

    let provider = configs.coding.provider;
    let actor = LlmActor::new(configs);
    let mut full_arm = Tally::new("A/full");
    let mut bounded_arm = Tally::new("B/bounded");
    let answers_dir = answer_dir();
    for sample in 1..=runs() {
        for (tally, prompt) in [
            (&mut full_arm, full.as_str()),
            (&mut bounded_arm, bounded.as_str()),
        ] {
            let started = std::time::Instant::now();
            let completion = match actor
                .complete_prompt_with_usage(prompt, LlmModelRole::Coding)
                .await
            {
                Ok(completion) => completion,
                Err(error) => {
                    let message = error.to_string();
                    // A refusal is recorded, not fatal: the on-device model rejects a prompt that does
                    // not fit its window, and that verdict on arm A is one of the results this harness
                    // exists to produce. Crashing here would throw away arm B's measurement.
                    eprintln!("  {} #{sample} refused: {}", tally.name, tail(&message));
                    if let Some(dir) = &answers_dir {
                        keep(
                            dir,
                            &answer_name(tally.name, sample, "refused.txt"),
                            &message,
                        );
                    }
                    tally.record_refusal(&message);
                    continue;
                }
            };
            let answer = strip_code_block_as_file(&completion.text);
            if let Some(dir) = &answers_dir {
                keep(dir, &answer_name(tally.name, sample, "cpp"), &answer);
            }
            let collapsed = describe_collapse(&answer).is_some();
            let syntax_ok = cpp_syntax_check(&answer).ok;
            // The gold standard, on the answer as it arrived: write it where both requests say the code
            // belongs and let the unit's own host test judge it. `cpp_syntax_check` is the floor of this,
            // not a substitute for it — an invented type name is valid C++ to tree-sitter.
            let gate = if gate_runnable {
                Some(gate_answer(&app, UNIT, &answer).await)
            } else {
                None
            };
            if let (Some(dir), Some(gate)) = (&answers_dir, &gate) {
                keep(
                    dir,
                    &answer_name(tally.name, sample, "gate.txt"),
                    &format!(
                        "compiled={} test-passed={} implemented={} {} seconds={:.1}\n{}\nshape={:?}",
                        gate.compiled,
                        gate.passed,
                        gate.ok(),
                        gate.repair_line(),
                        gate.seconds,
                        gate.output,
                        gate.redeclared
                    ),
                );
            }
            eprintln!(
                "  {} #{sample} answered in {:.1}s: {} chars · syntax_ok={syntax_ok} collapsed={collapsed}{}",
                tally.name,
                started.elapsed().as_secs_f64(),
                answer.chars().count(),
                match &gate {
                    Some(gate) => format!(
                        " · compiled={} test-passed={} implemented={} · {} (+{:.1}s)",
                        gate.compiled,
                        gate.passed,
                        gate.ok(),
                        gate.repair_line(),
                        gate.seconds
                    ),
                    None => " · gate: no cmake/ctest".to_string(),
                }
            );
            if let Some(gate) = &gate {
                // The rate is not the diagnosis: "invented a header" and "re-declared the class" are
                // different prompt failures, so the one line that names the refusal is printed here
                // rather than only for the first one.
                if !gate.ok() {
                    eprintln!("    {}", summarise_gate(gate));
                }
                tally.record_gate(gate);
            }
            tally.record(
                completion.usage.prompt_tokens,
                completion.usage.completion_tokens,
                syntax_ok,
                collapsed,
                answer,
            );
            // Stage 4: one capped second turn, only for an answer the gate refused. The retry's usage is
            // counted apart from the first attempt on purpose — the size claim is about the request the
            // plan would ship, and folding a follow-up into it would flatter the number it is checked by.
            let Some(first) = gate else { continue };
            if first.ok() {
                continue;
            }
            let follow_up = retry_prompt(prompt, UNIT, &first);
            let retry_started = std::time::Instant::now();
            let retry = match actor
                .complete_prompt_with_usage(&follow_up, LlmModelRole::Coding)
                .await
            {
                Ok(completion) => strip_code_block_as_file(&completion.text),
                Err(error) => {
                    // The follow-up is longer than the request it repeats, so the on-device window may
                    // refuse it where the first attempt fitted. Printed, not fatal: it is the retry that
                    // failed, and the first attempt's verdict is already recorded.
                    eprintln!("    retry #{sample} refused: {}", tail(&error.to_string()));
                    continue;
                }
            };
            if let Some(dir) = &answers_dir {
                keep(dir, &answer_name(tally.name, sample, "retry.cpp"), &retry);
            }
            let retry_gate = gate_answer(&app, UNIT, &retry).await;
            if let Some(dir) = &answers_dir {
                keep(
                    dir,
                    &answer_name(tally.name, sample, "retry.gate.txt"),
                    &format!(
                        "compiled={} test-passed={} implemented={} {} seconds={:.1}\n{}\nshape={:?}",
                        retry_gate.compiled,
                        retry_gate.passed,
                        retry_gate.ok(),
                        retry_gate.repair_line(),
                        retry_gate.seconds,
                        retry_gate.output,
                        retry_gate.redeclared
                    ),
                );
            }
            eprintln!(
                "    retry #{sample} in {:.1}s: compiled={} test-passed={} implemented={} (+{:.1}s)",
                retry_started.elapsed().as_secs_f64(),
                retry_gate.compiled,
                retry_gate.passed,
                retry_gate.ok(),
                retry_gate.seconds,
            );
            if !retry_gate.ok() {
                eprintln!("      {}", summarise_gate(&retry_gate));
            }
            tally.record_retry(&retry_gate);
        }
    }
    eprintln!("{}", full_arm.report());
    eprintln!("{}", bounded_arm.report());

    // The gate only says something about an answer if it was actually asked. When the tools are here and
    // an arm got answers, every one of them must have a verdict — a `compiled=` column that silently
    // skipped a sample would be the "check that cannot fail" this harness exists to avoid.
    if gate_runnable {
        for (arm, label) in [(&full_arm, "full"), (&bounded_arm, "bounded")] {
            assert!(
                arm.gated == arm.answers.len(),
                "the compile gate judged {} of the {label} arm's {} answer(s)",
                arm.gated,
                arm.answers.len()
            );
        }
    }

    // The size claim, counted the way the provider actually counts. An HTTP endpoint bills in
    // tokens and that is the number worth asserting; the on-device model exposes no tokenizer
    // (see `LlmProvider::AppleFoundationModels`), so its arms are compared in characters — the
    // Stage 3 caveat, made executable here.
    if provider == LlmProvider::AppleFoundationModels {
        eprintln!("usage: the on-device provider reports none (no tokenizer) — chars instead");
        assert!(
            bounded.chars().count() < full.chars().count(),
            "the bounded prompt is not smaller in characters: bounded={} full={}",
            bounded.chars().count(),
            full.chars().count()
        );
    } else {
        assert!(
            bounded_arm.prompt_tokens > 0 && full_arm.prompt_tokens > 0,
            "the provider reported no usage"
        );
        assert!(
            bounded_arm.prompt_tokens < full_arm.prompt_tokens,
            "the bounded prompt is not smaller: bounded={} full={}",
            bounded_arm.prompt_tokens,
            full_arm.prompt_tokens,
        );
    }
    // An arm can be refused before it generates anything — the on-device window is small enough that
    // the *full* request does not fit. What must still hold is that the bounded arm, the one the plan
    // would ship, is answered and holds structure; if the full arm was answered too, bounded may not be
    // worse than it.
    assert!(
        bounded_arm.calls > 0,
        "the bounded arm got no answer at all — {}",
        bounded_arm
            .first_refusal
            .clone()
            .unwrap_or_else(|| "(no refusal recorded)".to_string())
    );
    // Fidelity is compared against what arm A actually produced: a refusal adds no answer, so a full
    // arm that was refused outright cannot make the bounded arm look worse than it.
    assert!(
        bounded_arm.syntax_ok >= full_arm.syntax_ok,
        "the bounded prompt lost structural fidelity: bounded {}/{} vs full {}/{}",
        bounded_arm.syntax_ok,
        bounded_arm.calls,
        full_arm.syntax_ok,
        full_arm.calls,
    );
    assert!(
        bounded_arm.syntax_ok > 0,
        "the bounded arm never produced parsable C++ — {} collapse(s); last reply began:\n{}",
        bounded_arm.collapsed,
        bounded_arm.last_preview(),
    );
}
