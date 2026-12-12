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
//! named by `SPIRE_FILL_URL`, with no key at all — the Stage 3 comparison),
//! `SPIRE_FILL_FIXTURE=deep` (run the **A/B** arm on the deep fixture instead of the shallow one: the
//! design declares `pm_2_5`, so both requests carry it and size and structure are the only variables left —
//! the control the shallow fixture cannot be; the **stage** arm reads the same knob and switches to
//! [`deep_stage_fixture`], where `Readings.temperature` is declared and the driver returns one), and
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
    add_component, application_scaffold, build_host_test, component_edit_request,
    fold_inline_class, library_scaffold, normalize_filled_cxx, redeclared_contract,
    run_host_test_binary, unit_edit_request, unit_fill_request, ComponentKind,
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

/// The **stage** under test: the source stage of the ramen chain — the unit `main/`'s pump calls.
const STAGE: &str = "read";

/// A believable instruction for the stage — the one thing the design cannot supply.
const STAGE_INSTRUCTION: &str =
    "Read the temperature once per pass and push it on the readings port.";

/// Scaffold the ramen chain beside a library that carries the driver its source stage wraps.
///
/// The stage arm's counterpart of [`fixture`]: `read` is a **source** stage (it wraps `sen66` and
/// pushes `readings`), and `show` is its consumer. The library holds the driver because the stage's
/// header carries its handle — and the driver's own host test is what stands a fake bus in for the
/// device that is not there.
fn stage_fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().expect("temp root");
    let root = tmp.path().to_path_buf();

    let sensors = root.join("sensors");
    let library = library_scaffold("sensors", &[]).expect("the library scaffolds");
    write_files(&sensors, &library.files);
    add_component(&sensors, "sen66", ComponentKind::Driver, "i2c")
        .expect("the library gains the driver the stage wraps");

    let spec = parse_spec(examples::RAMEN_STAGE_CHAIN).expect("the stage chain parses");
    let application = application_scaffold("logger", &[], "../sensors", Some(&spec))
        .expect("the application scaffolds");
    let app = root.join("logger");
    write_files(&app, &application.files);
    (tmp, app)
}

/// The **filled** `rolling_average`, written as a fill would leave it — a real window mean, not the
/// `bool run()` stub `add_component` starts from. It is what a unit's edit is written against in a
/// project whose library has actually been filled.
const ROLLING_AVERAGE_HEADER: &str = r#"// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

#include <cstddef>

namespace rolling_average {

/// A fixed-window mean over the last samples the caller pushes.
class RollingAverage {
public:
    explicit RollingAverage(std::size_t window = 8);

    /// Add one sample; an older one leaves the window as it fills.
    void push(float sample);

    /// The mean of the samples in the window; `0.0f` until one is pushed.
    float average() const;

    /// How many samples the window currently holds (at most its size).
    std::size_t count() const;

private:
    static constexpr std::size_t kMaxWindow = 32;
    float samples_[kMaxWindow]{};
    std::size_t window_ = 8;
    std::size_t next_ = 0;
    std::size_t count_ = 0;
};

}  // namespace rolling_average
"#;

const ROLLING_AVERAGE_SOURCE: &str = r#"// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#include "rolling_average.hpp"

namespace rolling_average {

RollingAverage::RollingAverage(std::size_t window)
    : window_(window == 0 ? 1 : (window > kMaxWindow ? kMaxWindow : window)) {}

void RollingAverage::push(float sample) {
    samples_[next_] = sample;
    next_ = (next_ + 1) % window_;
    if (count_ < window_) {
        ++count_;
    }
}

float RollingAverage::average() const {
    if (count_ == 0) {
        return 0.0f;
    }
    float total = 0.0f;
    for (std::size_t i = 0; i < count_; ++i) {
        total += samples_[i];
    }
    return total / static_cast<float>(count_);
}

std::size_t RollingAverage::count() const { return count_; }

}  // namespace rolling_average
"#;

const ROLLING_AVERAGE_TEST: &str = r#"// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#include "rolling_average.hpp"

#include <cstdio>

namespace {

int failures = 0;

void expect(bool ok, const char* what) {
    if (!ok) {
        std::printf("FAIL %s\n", what);
        ++failures;
    }
}

}  // namespace

int main() {
    rolling_average::RollingAverage mean(2);
    expect(mean.count() == 0, "an empty window holds nothing");
    expect(mean.average() == 0.0f, "and reports no average it does not have");

    mean.push(2.0f);
    mean.push(4.0f);
    expect(mean.count() == 2, "two samples fill a two-sample window");
    expect(mean.average() == 3.0f, "the mean is the mean of what it holds");

    mean.push(6.0f);
    expect(mean.count() == 2, "a third sample does not grow the window");
    expect(mean.average() == 5.0f, "the oldest sample left");

    if (failures != 0) {
        std::printf("%d case(s) failed\n", failures);
        return 1;
    }
    std::printf("ok\n");
    return 0;
}
"#;

/// Write one file under `root`, creating its directory.
fn write_file(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().expect("a path has a parent")).expect("create dir");
    std::fs::write(&path, content).expect("write file");
}

/// The **deep** fixture: the same application as [`fixture`], with the two things the shallow one
/// leaves out — a library component that really computes (a window mean over `push`/`average`) and a
/// design that **declares its message fields** (`Reading.pm_2_5`, `Report.average`).
///
/// The shallow fixture proves a unit's *structure*; this one is what asks whether a fill can carry a value
/// through it. Kept alongside rather than replacing it: a rate from one is only comparable with the
/// other if both fixtures still exist.
fn deep_fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().expect("temp root");
    let root = tmp.path().to_path_buf();

    let sensors = root.join("sensors");
    let library = library_scaffold("sensors", &[]).expect("the library scaffolds");
    write_files(&sensors, &library.files);
    add_component(&sensors, "rolling_average", ComponentKind::Library, "")
        .expect("the library gains the component the unit uses");
    write_file(
        &sensors,
        "components/rolling_average/include/rolling_average.hpp",
        ROLLING_AVERAGE_HEADER,
    );
    write_file(
        &sensors,
        "components/rolling_average/src/rolling_average.cpp",
        ROLLING_AVERAGE_SOURCE,
    );
    write_file(
        &sensors,
        "components/rolling_average/test/rolling_average_test.cpp",
        ROLLING_AVERAGE_TEST,
    );

    let spec = parse_spec(examples::PM25_METER_DEEP).expect("the deep example parses");
    let application = application_scaffold("pm25-meter", &[], "../sensors", Some(&spec))
        .expect("the application scaffolds");
    let app = root.join("pm25-meter");
    write_files(&app, &application.files);
    (tmp, app)
}

/// The **filled** `sen66` driver, written as a fill would leave it — one accessor the stage's `pump()`
/// can assign from, not the `probe()`-only stub `add_component` starts from. It keeps the stub's
/// constructor and `probe()` so the stage header and `main/` still build the driver unchanged, and it
/// reaches the bus only through the seam's three calls.
const SEN66_HEADER: &str = r#"// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

#include <sen66_bus.hpp>

#include <cstdint>

namespace sen66 {

/// The Sensirion SEN66's temperature, as one exchange with the device returns it.
///
/// This is the filled counterpart of `add_component`'s stub: the constructor still takes the handle
/// `main/` opened, `probe()` still answers only if the part is really there, and `temperature()` is the
/// one value the `read` stage assigns a reading from.
class Sen66 {
public:
    explicit Sen66(BusHandle device);

    Sen66(const Sen66&) = delete;
    Sen66& operator=(const Sen66&) = delete;

    /// Ask the device for its temperature; `false` when it did not answer.
    bool probe();

    /// The temperature in °C from the last successful `probe()`.
    float temperature() const;

private:
    BusHandle device_;
    float temperature_ = 0.0f;
};

}  // namespace sen66
"#;

const SEN66_SOURCE: &str = r#"// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#include "sen66.hpp"

#include <sen66_bus.hpp>

namespace sen66 {

namespace {

// The one register this stage reads: the SEN66's temperature, as a signed milli-degree word.
constexpr std::uint8_t kTemperatureRegister = 0x00;

}  // namespace

Sen66::Sen66(BusHandle device) : device_(device) {}

bool Sen66::probe() {
    // One exchange: ask for the temperature, keep what a full answer carries. A short or absent reply
    // is the device saying it is not there — not a reading worth trusting.
    std::uint8_t reply[2] = {0, 0};
    const std::uint8_t request = kTemperatureRegister;
    if (!bus_write_read(device_, &request, 1, reply, sizeof reply)) {
        return false;
    }
    const std::int16_t milli = static_cast<std::int16_t>((reply[0] << 8) | reply[1]);
    temperature_ = static_cast<float>(milli) / 1000.0f;
    return true;
}

float Sen66::temperature() const { return temperature_; }

}  // namespace sen66
"#;

const SEN66_TEST: &str = r#"// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#include <sen66_bus.hpp>
#include "sen66.hpp"

#include <cstdio>
#include <vector>

namespace {

int failures = 0;

void expect(bool ok, const char* what) {
    if (!ok) {
        std::printf("FAIL %s\n", what);
        ++failures;
    }
}

}  // namespace

int main() {
    sen66::fake_reset();

    // The value the stage builds a reading from: one exchange, one temperature.
    sen66::Sen66 device(nullptr);
    sen66::fake_answer({0x09, 0xC4});  // 2500 milli-degrees → 2.5 °C
    expect(device.probe(), "probe() accepts a full answer");
    expect(device.temperature() == 2.5f, "the temperature is the one the device replied with");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x00},
           "it asked for the temperature register");

    // A device that does not answer is not a device that reads 0 °C.
    sen66::fake_reset();
    sen66::Sen66 absent(nullptr);
    expect(!absent.probe(), "probe() reports a device that said nothing");
    expect(absent.temperature() == 0.0f, "and holds no value it did not read");

    if (failures != 0) {
        std::printf("%d case(s) failed\n", failures);
        return 1;
    }
    std::printf("ok\n");
    return 0;
}
"#;

/// The **deep stage** fixture: the ramen chain with the two things the shallow one leaves out — a
/// driver that really returns a value (`float temperature() const`) and a design that **declares the
/// message field** it carries (`Readings.temperature`).
///
/// The shallow fixture proves a stage's *structure* and measured `pushes-a-built-value: 0/3` because it has
/// nothing to build a value from. This one gives the fill both facts and asks whether it builds one.
/// Kept alongside the shallow chain rather than replacing it, for the same reason [`deep_fixture`] is.
fn deep_stage_fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().expect("temp root");
    let root = tmp.path().to_path_buf();

    let sensors = root.join("sensors");
    let library = library_scaffold("sensors", &[]).expect("the library scaffolds");
    write_files(&sensors, &library.files);
    add_component(&sensors, "sen66", ComponentKind::Driver, "i2c")
        .expect("the library gains the driver the stage wraps");
    write_file(&sensors, "components/sen66/include/sen66.hpp", SEN66_HEADER);
    write_file(&sensors, "components/sen66/src/sen66.cpp", SEN66_SOURCE);
    write_file(&sensors, "components/sen66/test/sen66_test.cpp", SEN66_TEST);

    let spec = parse_spec(examples::RAMEN_STAGE_CHAIN_DEEP).expect("the deep stage chain parses");
    let application = application_scaffold("logger", &[], "../sensors", Some(&spec))
        .expect("the application scaffolds");
    let app = root.join("logger");
    write_files(&app, &application.files);
    (tmp, app)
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
    /// structure its answer cannot be. `None` when it has the scaffold's structure.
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
    /// in the structure the unit wanted, and a report that left it out would count a repair as a capability.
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
    // The structure is read here, not after the build: it is a property of the bytes, and a third leg that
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
/// built the header's, and the verdict read green. So this const is that answer's structure, and it must be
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

/// The same re-declaring structure, **filled in** — and the reason the fold exists.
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

/// **The Stage 5 structure exactly**: the class declares the state *and* uses it.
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

    // **The product's door, byte for byte.** `component_edit_request` is what `idf_component_edit`
    // calls; for a unit it returns `unit_fill_request` (Stage 7h). The live arm below is built through
    // this door rather than the builder, so what it sends is the *shipped* prompt — and this line is
    // what keeps the two from drifting apart without a live run to notice.
    let product = component_edit_request(&app, UNIT, INSTRUCTION, "", &[])
        .expect("the product's request builds");
    assert_eq!(
        product, bounded,
        "the product's door and the bounded builder disagree about a unit's request"
    );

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
        // The source's structure: bodies only, no second class.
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
        "the scaffold's own source is reported as re-declaring its contract — the structure check is wrong \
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
        "the re-declaring source was expected to compile, so the structure check would be doing the work \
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

    // **The repair, end to end**: the same structure with a body that does work. The fold moves it and the
    // unit's own host test — not the structure check — is what says the move was correct.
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

    // **The Stage 5 structure, answered with the member the header declares.** Four of six bounded answers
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

/// **The gate applies to a stage, and its third leg is the same one.**
///
/// The actor arm measures `air_quality`; a stage is the other half of a composition and the one a chain
/// is pumped through, so the measurement has to be able to judge it. The control here is the fixture
/// itself: the scaffold's own stage source passes all three legs. The fold is recorded rather than
/// required — a stage's class is a pair of port lambdas declared in its header, so its source may have
/// nothing to move, and `folded=false` with no refusal is the honest answer for the scaffold's source.
#[tokio::test]
async fn the_stage_gate_judges_the_scaffolds_own_source() {
    if !gate_is_runnable() {
        eprintln!("no cmake/ctest — the stage gate cannot run, so this is skipped");
        return;
    }
    let (_tmp, app) = stage_fixture();
    let source = unit_source_path(&app, STAGE);
    let pristine = std::fs::read_to_string(&source).expect("read the scaffolded source");

    let control = gate_answer(&app, STAGE, &pristine).await;
    assert!(
        control.compiled,
        "the scaffold's own stage source does not compile, so no stage verdict could be about a fill:\n{}",
        control.output
    );
    assert!(
        control.passed,
        "the scaffold's own stage host test does not pass, so `test-passed=` would mean nothing:\n{}",
        control.output
    );
    assert!(
        control.redeclared.is_none(),
        "the scaffold's own stage source is reported as not being the unit: {:?}",
        control.redeclared
    );
    // The fold is the leg that **may not apply**: a stage's class is its port lambdas, declared in the
    // header, so the scaffold's source has no class to move. Recorded as nothing-to-do, not as a refusal.
    assert!(
        !control.folded,
        "the fold moved the scaffold's own stage source, so something in it is not the unit"
    );
    assert!(
        control.fold_refusal.is_none(),
        "the fold refused the scaffold's own stage source: {:?}",
        control.fold_refusal
    );
    assert!(
        control.ok(),
        "the scaffold's own stage source fails the gate: {:?}",
        control.redeclared
    );

    // The third leg is a property of the bytes, so it reaches a stage without a build: a source that
    // repeats what the header declares is refused by name.
    let as_header = format!("#pragma once\n\n#include <{STAGE}.hpp>\n");
    assert!(
        redeclared_contract(STAGE, &as_header).is_some(),
        "a header written into a stage's source was not refused"
    );
}

/// **The deep fixture, and the limit it closed.**
///
/// The wrapped component is real — `push`/`average`/`count` — so both requests name the methods a fill
/// can call rather than a `run()` the library no longer has. The design also declares its message
/// fields, and both requests now carry them: the **full** request renders them inside the composition
/// (`- name: pm_2_5`), and the **bounded** request — the product's since Stage 7h — states them in the
/// declared-message-types block `UnitFillContext` gained when Stage 7l's limit was closed. So a fill
/// sent by the product knows `messages::Report` by name and `average` as its field.
///
/// The presence is pinned by name. Stage 7l found this fixture's bounded request dropped the fields and
/// the deep arm measured what that cost — denied `pm_2_5`, a fill wrote `pm25` three times out of three
/// — so the block is carried now and this test fails if a later change drops it again. The price is
/// measured rather than assumed: `the_declared_fields_the_bounded_request_carries_cost_this_many_tokens`
/// pins the block at ~59 tokens, 0.7% of the 8192-token window, for this design's two fields.
#[test]
fn the_deep_fixture_shows_what_the_bounded_request_keeps() {
    let (_tmp, app) = deep_fixture();
    let full = unit_edit_request(&app, UNIT, ComponentKind::Actor, INSTRUCTION)
        .expect("the full request builds");
    let bounded = component_edit_request(&app, UNIT, INSTRUCTION, "", &[])
        .expect("the product's request builds");

    // The real library reached both requests: the methods about to be called are the header's.
    for (label, request) in [("full", &full), ("bounded", &bounded)] {
        assert!(
            request.contains("void push(float sample);")
                && request.contains("float average() const;"),
            "the {label} request does not carry the filled component's methods:\n{request}"
        );
        assert!(
            !request.contains("bool run();"),
            "the shallow stub is still the library in the {label} request:\n{request}"
        );
    }

    // The scaffold **did** write the declared fields — the design reaches the tree.
    let messages = std::fs::read_to_string(app.join("components/messages/include/messages.hpp"))
        .expect("read the shared types header");
    assert!(
        messages.contains("float pm_2_5;") && messages.contains("float average;"),
        "the scaffold did not carry the design's declared fields:\n{messages}"
    );

    // The full request carries them, because it renders the composition as YAML.
    assert!(
        full.contains("- name: pm_2_5"),
        "the full request no longer carries the declared fields in its composition:\n{full}"
    );
    // …and the bounded one does too, in the declared-message-types block Stage 7l's limit was closed
    // with. If this starts failing the fact has been dropped from the projection again — and a fill
    // denied the field name invents a plausible wrong one, which the deep arm measured at three out of
    // three.
    assert!(
        bounded.contains("pm_2_5"),
        "the bounded request dropped the design's declared fields — restore them to `UnitFillContext`:\n\
         {bounded}"
    );
}

/// **The deep fixture's gate**: the unit's own source still compiles and passes when the library it
/// wraps really computes and the messages it sends really have fields.
///
/// The scaffold's source is the control: an empty `Report` and a `bool run()` would let this pass for
/// the wrong reason, so the fixture that this builds against is the one the assertions above describe.
#[tokio::test]
async fn the_deep_fixture_gate_judges_the_scaffolds_own_source() {
    if !gate_is_runnable() {
        eprintln!("no cmake/ctest — the deep gate cannot run, so this is skipped");
        return;
    }
    let (_tmp, app) = deep_fixture();
    let source = unit_source_path(&app, UNIT);
    let pristine = std::fs::read_to_string(&source).expect("read the scaffolded source");

    let control = gate_answer(&app, UNIT, &pristine).await;
    assert!(
        control.compiled,
        "the deep fixture's own source does not compile, so no deep verdict is about a fill:\n{}",
        control.output
    );
    assert!(
        control.passed,
        "the deep fixture's own host test does not pass, so `test-passed=` would mean nothing:\n{}",
        control.output
    );
    assert!(
        control.redeclared.is_none(),
        "the deep fixture's own source is reported as not being the unit: {:?}",
        control.redeclared
    );
    assert!(
        control.ok(),
        "the deep fixture's own source fails the gate: {:?}",
        control.redeclared
    );
}

/// **The deep stage fixture, and the facts it carries.**
///
/// The shallow chain declares no message fields and wraps a `probe()`-only stub, so the stage arm's fill
/// had no field to assign and no accessor to assign from — and measured `pushes-a-built-value: 0/3`.
/// This fixture states both facts: `Readings.temperature` is declared, and the `sen66` driver returns
/// one. The bounded request — the product's since Stage 7h — must carry them, and the rules must say to
/// turn them into a value.
///
/// Every presence is pinned by name, the way the actor's deep test pins `pm_2_5`: Stage 7l showed a
/// smaller request that drops a fact costs a fill its answer, so a later change that drops one here fails
/// this test rather than the live run. The shallow chain is the control — neither fact is there, which is
/// why it measured `0/3`.
#[test]
fn the_deep_stage_fixture_shows_what_the_bounded_request_keeps() {
    let (_tmp, app) = deep_stage_fixture();
    let full = unit_edit_request(&app, STAGE, ComponentKind::Stage, STAGE_INSTRUCTION)
        .expect("the full request builds for a stage");
    let bounded = component_edit_request(&app, STAGE, STAGE_INSTRUCTION, "", &[])
        .expect("the product's request builds for a stage");

    // The real driver reached both requests: the accessor the stage assigns from is the header's, and the
    // stub's `probe()`-only structure is gone. The qualified type is named by the stage's own header member.
    for (label, request) in [("full", &full), ("bounded", &bounded)] {
        assert!(
            request.contains("float temperature() const;"),
            "the {label} request does not carry the driver's accessor:\n{request}"
        );
        assert!(
            request.contains("sen66::Sen66"),
            "the {label} request does not name the driver's qualified type:\n{request}"
        );
    }

    // The scaffold **did** write the declared field — the design reaches the tree.
    let messages = std::fs::read_to_string(app.join("components/messages/include/messages.hpp"))
        .expect("read the shared types header");
    assert!(
        messages.contains("float temperature;"),
        "the scaffold did not carry the design's declared field:\n{messages}"
    );

    // The full request renders the composition as YAML; the bounded one states the same field in the
    // declared-message-types block the actor arm's deep test pins.
    assert!(
        full.contains("- name: temperature"),
        "the full request no longer carries the declared field in its composition:\n{full}"
    );
    assert!(
        bounded.contains("`float temperature`"),
        "the bounded request dropped the design's declared field:\n{bounded}"
    );

    // …and the rule that turns a declared field into a value is stated, because the field alone is a name
    // with nothing that says to assign it. The shallow arm measured what a structure-only prompt yields:
    // `messages::Readings readings{}` pushed unchanged, three times out of three.
    assert!(
        bounded.contains("a value it pushes is one it builds"),
        "the bounded stage request lost the rule that asks for a built value:\n{bounded}"
    );

    // The control: the shallow chain declares no type and its driver returns nothing, which is the half of
    // the `0/3` that was the fixture's rather than the model's.
    let (_shallow_tmp, shallow_app) = stage_fixture();
    let shallow = component_edit_request(&shallow_app, STAGE, STAGE_INSTRUCTION, "", &[])
        .expect("the shallow product's request builds");
    assert!(
        !shallow.contains("float temperature() const;"),
        "the shallow request unexpectedly carries the deep driver's accessor:\n{shallow}"
    );
    assert!(
        !shallow.contains("Message types the design **declared**"),
        "the shallow request unexpectedly declares a message type:\n{shallow}"
    );
}

/// **The deep stage fixture's gate**: the stage's own source still compiles and passes when the driver it
/// wraps really returns a value and the message it pushes really has a field.
///
/// The scaffold's source is the control: an empty `Readings` and a `probe()`-only stub would let the deep
/// arm's gate pass for the wrong reason, so the fixture the live run measures against is asserted here.
#[tokio::test]
async fn the_deep_stage_gate_judges_the_scaffolds_own_source() {
    if !gate_is_runnable() {
        eprintln!("no cmake/ctest — the deep stage gate cannot run, so this is skipped");
        return;
    }
    let (_tmp, app) = deep_stage_fixture();
    let source = unit_source_path(&app, STAGE);
    let pristine = std::fs::read_to_string(&source).expect("read the scaffolded source");

    let control = gate_answer(&app, STAGE, &pristine).await;
    assert!(
        control.compiled,
        "the deep stage fixture's own source does not compile, so no deep verdict is about a fill:\n{}",
        control.output
    );
    assert!(
        control.passed,
        "the deep stage fixture's own host test does not pass, so `test-passed=` would mean nothing:\n{}",
        control.output
    );
    assert!(
        control.redeclared.is_none(),
        "the deep stage fixture's own source is reported as not being the unit: {:?}",
        control.redeclared
    );
    assert!(
        control.ok(),
        "the deep stage fixture's own source fails the gate: {:?}",
        control.redeclared
    );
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
    /// Of the answers a stage arm read for *meaning* — whether the value it pushes is one it built — how
    /// many were. Kept apart from `implemented` because the two disagree: the gate claims the stage's
    /// **structure** (the ports, the `>>` links, `pump`'s signature), and an answer that builds nothing and
    /// pushes a value-initialised message passes it. Only an arm that sets `built_judged` reports the column.
    built: usize,
    built_judged: usize,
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
            built: 0,
            built_judged: 0,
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

    /// Whether an answer pushes a value it built, for the arms that can ask — see
    /// [`pushes_a_built_value`]. Reported, not asserted: the stage's measured 0/3 is the finding, and a
    /// harness that refused the number would have thrown it away.
    fn record_built(&mut self, built: bool) {
        self.built_judged += 1;
        self.built += usize::from(built);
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
        if self.built_judged > 0 {
            line.push_str(&format!(
                "\n            pushes-a-built-value: {}/{} (the gate claims the structure; this is the meaning)",
                self.built, self.built_judged
            ));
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
///
/// The cut lands on a **word boundary** and is marked with an ellipsis. Cutting at exactly 160 characters
/// split the helper's path in the AFM refusal and the report read
/// `pire/spire-esp32/tools/afm-bridge/spire-afm-bridge` exited exit status: 1:` — a fragment of a
/// path that a reader takes for the path, with nothing saying a word was lost.
fn tail(message: &str) -> String {
    let collapsed = message.split_whitespace().collect::<Vec<_>>().join(" ");
    const KEEP: usize = 160;
    let length = collapsed.chars().count();
    if length <= KEEP {
        return collapsed;
    }
    let mut kept: String = collapsed.chars().skip(length - KEEP).collect();
    if let Some(space) = kept.find(' ') {
        kept.drain(..=space);
    }
    format!("…{kept}")
}

/// Whether a stage's answer pushes a value it **built**, rather than a value-initialised message.
///
/// The gold standard cannot answer this and never claimed to. A stage's scaffolded host test asserts the
/// **structure** — every port the design named is declared, the `>>` links compile in the direction the value
/// travels, `pump` has the signature `main/` calls — and leaves the value cases as a `TODO`, because only
/// the fill knows what the stage makes of a value. So `messages::Readings readings{}; out_readings(readings);`
/// compiles, passes ctest and pushes an **empty** message. That is what all three deepseek answers on the
/// ramen fixture did, and it is why the stage arm needs a column the gate does not have.
///
/// The rule is the one a text check can state without a compiler: a message declared with `{}` has every
/// field zeroed, so it must have a field **assigned** before it is pushed. A message built any other way —
/// aggregate-initialised with values, declared uninitialised and then filled, or taken from the driver
/// outright — is a built value and passes. The check is deliberately narrow: it reads whole lines, so a
/// fill that assigns inside a one-line `if` body is not credited.
fn pushes_a_built_value(answer: &str) -> bool {
    for line in answer.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("messages::") else {
            continue;
        };
        // `messages::Readings readings{};` — value-initialised. `{` with anything inside it is a value.
        if !rest.contains("{};") {
            continue;
        }
        let declaration = rest.split('{').next().unwrap_or("").trim();
        let mut parts = declaration.split_whitespace();
        let (Some(_type_name), Some(variable)) = (parts.next(), parts.next()) else {
            continue;
        };
        let variable = variable.trim_end_matches(';').trim();
        if variable.is_empty() {
            continue;
        }
        let assigned = format!("{variable}.");
        // `readings.pm_2_5 = …` is a fill; `readings.pm_2_5 == 0.0f` is a question about the zeroes.
        let built = answer.lines().any(|other| {
            let other = other.trim();
            let Some(tail) = other.strip_prefix(&assigned) else {
                return false;
            };
            tail.contains('=')
                && !tail.contains("==")
                && !tail.contains("!=")
                && !tail.contains("<=")
                && !tail.contains(">=")
        });
        if !built {
            return false;
        }
    }
    true
}

/// The control for [`pushes_a_built_value`]: the exact answer the stage arm measured says **no**, and the
/// structures that do build a value say **yes**. Without this pair the column could be a check that cannot
/// fail — the failure mode `host_test_gaps` exists to catch, one level up in the harness itself.
#[test]
fn an_empty_message_pushed_onward_is_not_a_fill() {
    let measured = r#"// SPDX-License-Identifier: GPL-3.0-or-later

#include <read.hpp>

namespace read {

bool Read::pump() {
    if (!sen66_) {
        return false;
    }
    if (!sen66_->probe()) {
        return false;
    }
    messages::Readings readings{};
    out_readings(readings);
    return true;
}

}  // namespace read
"#;
    assert!(
        !pushes_a_built_value(measured),
        "the answer the stage arm measured pushes an empty message and must not read as a fill"
    );

    let filled = measured.replace(
        "    out_readings(readings);",
        "    readings.pm_2_5 = sen66_->pm_2_5();\n    out_readings(readings);",
    );
    assert!(
        pushes_a_built_value(&filled),
        "an assigned field is a built value"
    );

    // The **deep stage fixture's** answer, which is the one the column is meant to reward: the field is
    // `temperature`, the accessor is `temperature()`, and the assignment is on its own line — what the
    // stage rules ask for in as many words. The shallow fixture could not produce this answer, because it
    // declared neither the field nor the accessor.
    let deep = measured.replace(
        "    out_readings(readings);",
        "    readings.temperature = sen66_->temperature();\n    out_readings(readings);",
    );
    assert!(
        pushes_a_built_value(&deep),
        "an answer that assigns the deep fixture's declared field is a built value"
    );
    // …and the shallow answer on the deep fixture — no assignment, only the zeroes — is still not one.
    assert!(
        !pushes_a_built_value(measured),
        "the empty message does not become a fill because the fixture gained a field"
    );

    // A message built two other ways, both legitimate: aggregate-initialised with values, and one taken
    // from the driver whole.
    assert!(pushes_a_built_value(
        "    messages::Readings readings{sen66_->pm_2_5(), 0.0f};\n    out_readings(readings);\n"
    ));
    assert!(pushes_a_built_value(
        "    out_readings(sen66_->readings());\n"
    ));
    // Declared uninitialised and then filled is a built value too.
    assert!(pushes_a_built_value(
        "    messages::Readings readings;\n    readings.average = 0.0f;\n    out_readings(readings);\n"
    ));
    // A **comparison** against the zeroes is not an assignment: the message is still empty when it goes.
    assert!(
        !pushes_a_built_value(
            "    messages::Readings readings{};\n    readings.pm_2_5 == 0.0f ? out_readings(readings) : \
             out_readings(readings);\n"
        ),
        "`==` asks about the zeroes rather than replacing them"
    );
}

/// One line naming *how* the gate refused an answer.
///
/// `build_host_test` keeps the whole transcript — configure, every object, the link — and a report wants
/// the one line that says what was wrong with the fill. The compiler's `error:` line is that line; a
/// test failure has no such marker, so the first non-empty line of `ctest`'s output stands in.
fn summarise_gate(gate: &AnswerGate) -> String {
    // A source that builds and passes but is not the unit: the structure has its own sentence, and the build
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
/// unit has no compiler error at all — its structure's sentence is the refusal.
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

/// The live model, from the environment — the resolution both live arms share.
///
/// `SPIRE_FILL_PROVIDER=apple_foundation_models` runs against the on-device helper instead of an HTTP
/// endpoint — the Stage 3 comparison, and the reason the backend exists. It is keyless by design, so
/// the key skip is the HTTP provider's question only (see `LlmProvider::needs_api_key`).
///
/// `None` means "there is no model to ask", with the reason printed: a caller returns rather than
/// failing, because an unconfigured machine is not a failed measurement.
fn live_configs() -> Option<spire_core::subsystems::llm::llm::LlmRoleConfigs> {
    let mut configs = spire_core::config::resolve_llm_configs();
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
        return None;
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
    Some(configs)
}

/// The fixture the A/B arm builds from: the shallow `air_quality` by default, the **deep** one with
/// `SPIRE_FILL_FIXTURE=deep`.
///
/// The shallow tree declares no message fields, so the A/B run cannot exercise the
/// `{declared_message_types}` block at all — arm A carries the fields inside the composition it renders,
/// arm B carries them in Stage 7l's block, and a design that declares none gives both nothing to carry.
/// `deep` holds the facts **equal on both sides** and leaves size and structure as the only variables, which
/// is the control for "does shrinking help" that the shallow run could not be. The premise needs no
/// separate test: `the_deep_fixture_shows_what_the_bounded_request_keeps` already asserts that both
/// requests carry `pm_2_5`.
fn ab_fixture() -> (&'static str, tempfile::TempDir, PathBuf) {
    match std::env::var("SPIRE_FILL_FIXTURE").ok().as_deref() {
        Some("deep") => {
            let (tmp, app) = deep_fixture();
            (
                "air_quality · deep (a computing library, declared fields)",
                tmp,
                app,
            )
        }
        _ => {
            let (tmp, app) = fixture();
            (
                "air_quality · shallow (`bool run()` stub, no message fields)",
                tmp,
                app,
            )
        }
    }
}

/// The stage arm's fixture, selected by the same `SPIRE_FILL_FIXTURE=deep` knob the A/B arm uses.
///
/// The shallow chain states the ports and nothing about what crosses them, so `pushes_a_built_value`
/// measured `0/3` on it — a fill had no field to assign and no accessor to assign from. The deep chain
/// declares `Readings.temperature` and a filled `sen66` with `float temperature() const`, so the same
/// column asks whether a fill builds the value it pushes rather than only that it keeps the structure. A
/// rate from one is compared only with the other, which is why both fixtures still exist.
fn stage_arm_fixture() -> (&'static str, tempfile::TempDir, PathBuf) {
    match std::env::var("SPIRE_FILL_FIXTURE").ok().as_deref() {
        Some("deep") => {
            let (tmp, app) = deep_stage_fixture();
            (
                "read · deep (a returning driver, declared fields)",
                tmp,
                app,
            )
        }
        _ => {
            let (tmp, app) = stage_fixture();
            (
                "read · shallow (a `probe()`-only stub, no message fields)",
                tmp,
                app,
            )
        }
    }
}

/// **The bounded request loses nothing on the real model.**
///
/// Sends arm A and arm B to the configured model `SPIRE_FILL_RUNS` times each and reports, per arm: the
/// provider's own token counts, the first-attempt `cpp_syntax_check` verdict, whether a reply collapsed,
/// and whether the same prompt was answered identically every time. Arm B is built through
/// **`component_edit_request`** — the door `idf_component_edit` takes — so the number describes the
/// prompt the product ships, not a function only the harness calls. Where `cmake` and `ctest` are present
/// it also runs the **gold standard** on every answer — staged as the unit's source, built, and run
/// through the unit's own host test — and reports `compiled=`/`test-passed=` rather than asserting a rate,
/// because a small model's reply failing to compile is a result and not a harness fault. The assertions
/// are the Stage 1 claims: the bounded prompt is genuinely smaller on the provider's count, and it does not
/// cost first-attempt structural validity.
///
/// `SPIRE_FILL_FIXTURE=deep` runs the same comparison on the deep fixture, where the declared fields are
/// really declared — the run that isolates prompt size from the facts the shallow tree never had. Compare
/// neither to a `pm_2_5` count: that is the deep arm's (`the_deep_fill_lands_on_the_real_model`), which
/// also keeps the second attempt.
#[ignore = "live model: sends real completions — run explicitly with `--ignored`"]
#[tokio::test]
async fn the_bounded_request_loses_nothing_on_the_real_model() {
    let Some(configs) = live_configs() else {
        return;
    };

    let (fixture_name, _tmp, app) = ab_fixture();
    let full = unit_edit_request(&app, UNIT, ComponentKind::Actor, INSTRUCTION)
        .expect("the full request builds");
    // Arm B is the **product's** request, not the bounded builder: `component_edit_request` is what
    // `idf_component_edit` calls, and its unit branch returns `unit_fill_request` (Stage 7h). Built
    // through the door, the arm measures the prompt the product ships — and if a later change routed a
    // unit somewhere else, this arm would follow it instead of keeping a function nobody calls from the
    // product measurable. The two are byte-identical today; the control above says so offline.
    let bounded = component_edit_request(&app, UNIT, INSTRUCTION, "", &[])
        .expect("the product's request builds");

    eprintln!(
        "live endpoint: {} ({})\n  fixture {fixture_name} · estimate full {} tok · bounded {} tok",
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
            // `describe_collapse` is a **loop** detector, and it is right not to fire here: an arm-A answer
            // that narrates and then sends DeepSeek's tool-call dialect is not a repeat, it is the wrong
            // kind of turn — so the honest tally for that arm reads `syntax_ok=0/3 collapsed=0`, and the
            // kept `a-full-N.cpp` is what documents the structure.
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
                        "compiled={} test-passed={} implemented={} {} seconds={:.1}\n{}\nstructure={:?}",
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
                        "compiled={} test-passed={} implemented={} {} seconds={:.1}\n{}\nstructure={:?}",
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

/// **The first live measurement of a *stage*.** The actor arm measured `air_quality`; a stage is the
/// other half of a composition, and until now its fill had never been run against a device.
///
/// The request is the product's (`component_edit_request`), the gate is the one the actor arm uses
/// (compile, the stage's own host test, `redeclared_contract`), and the fold's behaviour is recorded
/// rather than required: a stage's class is a pair of port lambdas in its header, so an answer may have
/// nothing to move — `folded=` / `folded=refused (...)` says which. The rate is reported, not asserted:
/// a small model failing this is a result, and the point of the run is the number.
///
/// One column is this arm's own: **`pushes-a-built-value`** ([`pushes_a_built_value`]). The gate cannot
/// supply it — a stage's scaffolded host test asserts the *structure* (every port the design named, the `>>`
/// links, `pump`'s signature) and leaves the value cases to the fill — and the shallow fixture's measured
/// answers showed why it matters: all three deepseek replies were `compiled=3/3 test-passed=3/3
/// implemented=3/3` while their bodies built nothing, declaring `messages::Readings readings{}` and
/// pushing the **empty** message. A gold standard that reports `implemented=3/3` for that has measured
/// the seam, not the fill.
///
/// `SPIRE_FILL_FIXTURE=deep` runs the same arm on [`deep_stage_fixture`], where the design declares
/// `Readings.temperature` and the `sen66` driver really returns one — the run that asks whether the
/// prompt's facts (and its "a value it pushes is one it builds" rule) let a fill build the value rather
/// than only keep the structure. Keep `implemented` alongside the column so a disagreement stays visible.
///
/// ```text
/// SPIRE_FILL_PROVIDER=apple_foundation_models SPIRE_FILL_URL=$PWD/tools/afm-bridge/spire-afm-bridge \
/// SPIRE_FILL_ANSWER_DIR=/tmp/spire-fill-answers SPIRE_FILL_RUNS=3 SPIRE_FILL_FIXTURE=deep \
///   cargo test -p spire-esp32 --test small_model_fill_live_measurement \
///   the_stage_fill_lands_on_the_real_model -- --ignored --nocapture
/// ```
#[ignore = "live model: sends real completions — run explicitly with `--ignored`"]
#[tokio::test]
async fn the_stage_fill_lands_on_the_real_model() {
    let Some(configs) = live_configs() else {
        return;
    };
    let (fixture_name, _tmp, app) = stage_arm_fixture();
    let request = component_edit_request(&app, STAGE, STAGE_INSTRUCTION, "", &[])
        .expect("the product's request builds for a stage");
    eprintln!(
        "live endpoint: {} ({})\n  fixture {fixture_name} (ramen, source stage) · estimate {} tok",
        configs.coding.api_url,
        configs.coding.model,
        estimate_tokens(&request),
    );

    let gate_runnable = gate_is_runnable();
    if gate_runnable {
        eprintln!(
            "gold standard: every answer is written to components/{STAGE}/src/{STAGE}.cpp, built with \
             `cmake --build --clean-first`, then run with ctest"
        );
    } else {
        eprintln!("gold standard: skipped — cmake/ctest are not on PATH");
    }

    let actor = LlmActor::new(configs);
    let mut tally = Tally::new("C/stage");
    let answers_dir = answer_dir();
    for sample in 1..=runs() {
        let started = std::time::Instant::now();
        let completion = match actor
            .complete_prompt_with_usage(&request, LlmModelRole::Coding)
            .await
        {
            Ok(completion) => completion,
            Err(error) => {
                let message = error.to_string();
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
        // The one claim the scaffold's host test cannot make: it asserts the structure, and its value cases are
        // left to the fill. A stage that builds nothing and pushes `messages::Readings readings{}` passes it
        // while reading nothing, which is what all three measured answers did.
        let built = pushes_a_built_value(&answer);

        let gate = if gate_runnable {
            Some(gate_answer(&app, STAGE, &answer).await)
        } else {
            None
        };

        if let (Some(dir), Some(gate)) = (&answers_dir, &gate) {
            keep(
                dir,
                &answer_name(tally.name, sample, "gate.txt"),
                &format!(
                    "compiled={} test-passed={} implemented={} {} seconds={:.1}\n{}\nstructure={:?}",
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
        eprintln!(
            "      pushes-a-built-value: {built} — {}",
            if built {
                "the value it pushes is one it built"
            } else {
                "a value-initialised message; the gate's structure holds and nothing was read"
            }
        );

        if let Some(gate) = &gate {
            if !gate.ok() {
                eprintln!("    {}", summarise_gate(gate));
            }
            tally.record_gate(gate);
        }
        tally.record_built(built);

        tally.record(
            completion.usage.prompt_tokens,
            completion.usage.completion_tokens,
            syntax_ok,
            collapsed,
            answer,
        );

        // The same capped second turn the actor arm uses: a refusal is fed back, not re-rolled.
        let Some(first) = gate else { continue };
        if first.ok() {
            continue;
        }
        let follow_up = retry_prompt(&request, STAGE, &first);
        let retry = match actor
            .complete_prompt_with_usage(&follow_up, LlmModelRole::Coding)
            .await
        {
            Ok(completion) => strip_code_block_as_file(&completion.text),
            Err(error) => {
                eprintln!("    retry #{sample} refused: {}", tail(&error.to_string()));
                continue;
            }
        };
        if let Some(dir) = &answers_dir {
            keep(dir, &answer_name(tally.name, sample, "retry.cpp"), &retry);
        }
        let retry_gate = gate_answer(&app, STAGE, &retry).await;
        if let Some(dir) = &answers_dir {
            keep(
                dir,
                &answer_name(tally.name, sample, "retry.gate.txt"),
                &format!(
                    "compiled={} test-passed={} implemented={} {} seconds={:.1}\n{}\nstructure={:?}",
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
        if !retry_gate.ok() {
            eprintln!("      {}", summarise_gate(&retry_gate));
        }
        tally.record_retry(&retry_gate);
    }
    eprintln!("{}", tally.report());

    // Same rule as the actor arm: a `compiled=` column that skipped a sample would be the check that
    // cannot fail. The rate itself is the result, so it is printed rather than asserted.
    if gate_runnable {
        assert!(
            tally.gated == tally.answers.len(),
            "the compile gate judged {} of the stage arm's {} answer(s)",
            tally.gated,
            tally.answers.len()
        );
    }
    // And the same rule for the column the gate cannot produce: every answer the arm kept was read for
    // whether it builds the value it pushes. `0/3` is a result — it is the finding — but an unread answer
    // would be a column that silently shrank.
    assert!(
        tally.built_judged == tally.answers.len(),
        "the built-value check judged {} of the stage arm's {} answer(s)",
        tally.built_judged,
        tally.answers.len()
    );
}

/// **The deep arm.** `air_quality` filled on a tree where the library really computes and the design
/// really declares its fields — the fixture Stage 7l built and did not run.
///
/// The other arms measure a fill's *structure*. The shallow fixture's library is a `bool run()` stub and its
/// messages are empty, so an answer that compiles, passes and is the unit has proved only that it kept
/// the contract. Here the contract has something to carry: the member is a `RollingAverage` with
/// `push(float)` and `average() const`, and `messages::Report` really has `average`.
///
/// So beside the gate's verdict the arm reports two counts the shallow arms cannot ask — whether an
/// answer **calls the library it was given** (`push(`/`average()`, rather than a stub of its own), and
/// whether it names the declared field the design states (`pm_2_5`). Both are reported and never
/// asserted; the second is the one Stage 7l's limit was measured with — denied the field and its type
/// (before the block was carried) a fill wrote `pm25` in three answers out of three, and given the name
/// it uses it. The count turns "state the fact" from a claim about the prompt into a measurement of the
/// fill.
///
/// ```text
/// SPIRE_FILL_PROVIDER=apple_foundation_models SPIRE_FILL_URL=$PWD/tools/afm-bridge/spire-afm-bridge \
/// SPIRE_FILL_ANSWER_DIR=/tmp/spire-fill-answers SPIRE_FILL_RUNS=3 \
///   cargo test -p spire-esp32 --test small_model_fill_live_measurement \
///   the_deep_fill_lands_on_the_real_model -- --ignored --nocapture
/// ```
#[ignore = "live model: sends real completions — run explicitly with `--ignored`"]
#[tokio::test]
async fn the_deep_fill_lands_on_the_real_model() {
    let Some(configs) = live_configs() else {
        return;
    };

    let (_tmp, app) = deep_fixture();
    // The product's door, as for every other arm: the prompt measured is the one `idf_component_edit`
    // sends, not a function only this harness calls.
    let request = component_edit_request(&app, UNIT, INSTRUCTION, "", &[])
        .expect("the product's request builds");

    eprintln!(
        "live endpoint: {} ({})\n  fixture {UNIT} (pm25 deep: a computing library, declared fields) · \
         estimate {} tok",
        configs.coding.api_url,
        configs.coding.model,
        estimate_tokens(&request),
    );

    let gate_runnable = gate_is_runnable();
    if gate_runnable {
        eprintln!(
            "gold standard: every answer is written to components/{UNIT}/src/{UNIT}.cpp, built with \
             `cmake --build --clean-first`, then run with ctest"
        );
    } else {
        eprintln!("gold standard: skipped — cmake/ctest are not on PATH");
    }

    let actor = LlmActor::new(configs);
    let mut tally = Tally::new("D/deep");
    let answers_dir = answer_dir();
    for sample in 1..=runs() {
        let started = std::time::Instant::now();
        let completion = match actor
            .complete_prompt_with_usage(&request, LlmModelRole::Coding)
            .await
        {
            Ok(completion) => completion,
            Err(error) => {
                let message = error.to_string();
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
                    "compiled={} test-passed={} implemented={} {} seconds={:.1}\n{}\nstructure={:?}",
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

        // The same capped second turn every arm uses: a refusal is fed back, not re-rolled.
        let Some(first) = gate else { continue };
        if first.ok() {
            continue;
        }
        let follow_up = retry_prompt(&request, UNIT, &first);
        let retry = match actor
            .complete_prompt_with_usage(&follow_up, LlmModelRole::Coding)
            .await
        {
            Ok(completion) => strip_code_block_as_file(&completion.text),
            Err(error) => {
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
                    "compiled={} test-passed={} implemented={} {} seconds={:.1}\n{}\nstructure={:?}",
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
        if !retry_gate.ok() {
            eprintln!("      {}", summarise_gate(&retry_gate));
        }
        tally.record_retry(&retry_gate);
    }
    eprintln!("{}", tally.report());

    // What the shallow fixture cannot ask, counted from the answers the arm kept — a property of what the
    // model wrote rather than of what the prompt said. Neither count is asserted: the rate is the result.
    let answers = tally.answers.len();
    let uses_library = tally
        .answers
        .iter()
        .filter(|answer| answer.contains("push(") && answer.contains("average()"))
        .count();
    let names_field = tally
        .answers
        .iter()
        .filter(|answer| answer.contains("pm_2_5"))
        .count();
    eprintln!(
        "  carried: calls the library's `push()`/`average()` in {uses_library}/{answers} answer(s) · \
         names the declared field `pm_2_5` in {names_field}/{answers} (the bounded request states the \
         field and its type — Stage 7l's block, carried)"
    );

    // Same rule as the other arms: a `compiled=` column that skipped a sample would be the check that
    // cannot fail.
    if gate_runnable {
        assert!(
            tally.gated == tally.answers.len(),
            "the compile gate judged {} of the deep arm's {} answer(s)",
            tally.gated,
            tally.answers.len()
        );
    }
}
