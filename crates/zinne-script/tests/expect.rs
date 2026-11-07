//! `pm.expect` and `pm.response.to.*` (Task 5): a table of expressions, each
//! run as `pm.test('<n>', () => { <expression> })`.

use std::sync::Arc;
use std::time::Duration;

use zinne_core::model::Request;
use zinne_script::{
    Iteration, Limits, Phase, PhaseInput, Script, ScriptResponse, TestOutcome, Vars, run_phase,
};

use Expect::{Failed, Passed};

enum Expect {
    Passed,
    Failed(&'static str),
}

fn response(
    status: u16,
    reason: &str,
    headers: &[(&str, &str)],
    body: &'static str,
) -> ScriptResponse {
    ScriptResponse {
        status,
        reason: reason.into(),
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        body: bytes::Bytes::from_static(body.as_bytes()),
        elapsed: Duration::from_millis(5),
    }
}

fn run_table(res: Option<ScriptResponse>, rows: &[(&str, Expect)]) {
    let mut code = String::new();
    for (i, (expr, _)) in rows.iter().enumerate() {
        code.push_str(&format!("pm.test('{i}', () => {{ {expr} }});\n"));
    }
    let out = run_phase(PhaseInput {
        phase: if res.is_some() {
            Phase::Post
        } else {
            Phase::Pre
        },
        scripts: vec![Script {
            origin: "request".into(),
            code,
        }],
        request: Request::default(),
        response: res,
        vars: Vars::default(),
        limits: Limits::default(),
        cancelled: Arc::new(|| false),
        iteration: Iteration::default(),
        sender: None,
    });
    assert!(out.failures.is_empty(), "{:?}", out.failures);
    assert_eq!(out.tests.len(), rows.len());
    let mut bad = vec![];
    for (i, (expr, want)) in rows.iter().enumerate() {
        let got = &out.tests[i].outcome;
        let ok = match (want, got) {
            (Passed, TestOutcome::Passed) => true,
            (Failed(m), TestOutcome::Failed(g)) => m == g,
            _ => false,
        };
        if !ok {
            bad.push(format!("{expr}\n    got {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn expect_table() {
    let rows: Vec<(&str, Expect)> = vec![
        // chains and flags are no-ops / flags
        (
            "pm.expect(1).to.be.been.is.that.which.and.has.have.with.at.of.same.but.does.still.also.equal(1)",
            Passed,
        ),
        // equal
        (
            "pm.expect(404).to.equal(200)",
            Failed("expected 404 to equal 200"),
        ),
        ("pm.expect(200).to.equal(200)", Passed),
        (
            "pm.expect(200).to.equals(200); pm.expect(200).to.eq(200)",
            Passed,
        ),
        (
            "pm.expect(1).to.not.equal(1)",
            Failed("expected 1 to not equal 1"),
        ),
        ("pm.expect(1).to.not.equal(2)", Passed),
        (
            "pm.expect(1).to.equal('1')",
            Failed("expected 1 to equal '1'"),
        ),
        (
            "pm.expect({a: 1}).to.equal({a: 1})",
            Failed("expected { a: 1 } to equal { a: 1 }"),
        ),
        ("pm.expect({a: 1}).to.deep.equal({a: 1})", Passed),
        (
            "pm.expect({a: 1}).to.deep.equal({a: 2})",
            Failed("expected { a: 1 } to deeply equal { a: 2 }"),
        ),
        (
            "pm.expect({a: 1}).to.not.deep.equal({a: 1})",
            Failed("expected { a: 1 } to not deeply equal { a: 1 }"),
        ),
        (
            "pm.expect(NaN).to.equal(NaN)",
            Failed("expected NaN to equal NaN"),
        ),
        // eql
        (
            "pm.expect([1, {a: 2}]).to.eql([1, {a: 2}]); pm.expect([1]).to.eqls([1])",
            Passed,
        ),
        (
            "pm.expect([1, 2]).to.eql([1, 3])",
            Failed("expected [ 1, 2 ] to deeply equal [ 1, 3 ]"),
        ),
        (
            "pm.expect('a').to.not.eql('a')",
            Failed("expected 'a' to not deeply equal 'a'"),
        ),
        // a / an
        (
            "pm.expect([]).to.be.an('array'); pm.expect(null).to.be.a('null')",
            Passed,
        ),
        (
            "pm.expect([]).to.be.an('object')",
            Failed("expected [] to be an object"),
        ),
        (
            "pm.expect('x').to.be.a('number')",
            Failed("expected 'x' to be a number"),
        ),
        (
            "pm.expect(new Date()).to.be.a('date'); pm.expect(/x/).to.be.a('regexp')",
            Passed,
        ),
        (
            "pm.expect({}).to.be.an('object'); pm.expect(undefined).to.be.an('undefined')",
            Passed,
        ),
        (
            "pm.expect(() => 1).to.be.a('function'); pm.expect(true).to.be.a('boolean')",
            Passed,
        ),
        (
            "pm.expect(1).to.not.be.a('number')",
            Failed("expected 1 to not be a number"),
        ),
        (
            "pm.expect(1).to.be.a('String')",
            Failed("expected 1 to be a string"),
        ),
        // instanceof
        (
            "class Foo {}; pm.expect(new Foo()).to.be.an.instanceof(Foo)",
            Passed,
        ),
        (
            "class Foo {}; pm.expect({}).to.be.an.instanceOf(Foo)",
            Failed("expected {} to be an instance of Foo"),
        ),
        (
            "pm.expect([]).to.not.be.an.instanceof(Array)",
            Failed("expected [] to not be an instance of Array"),
        ),
        // include
        (
            "pm.expect('abc').to.include('b'); pm.expect('abc').to.contain('c')",
            Passed,
        ),
        (
            "pm.expect('abc').to.include('z')",
            Failed("expected 'abc' to include 'z'"),
        ),
        (
            "pm.expect([1, 2]).to.includes(2); pm.expect([1, 2]).to.contains(1)",
            Passed,
        ),
        (
            "pm.expect([1, 2]).to.include(3)",
            Failed("expected [ 1, 2 ] to include 3"),
        ),
        ("pm.expect([{a: 1}]).to.deep.include({a: 1})", Passed),
        (
            "pm.expect([{a: 1}]).to.include({a: 1})",
            Failed("expected [ { a: 1 } ] to include { a: 1 }"),
        ),
        (
            "pm.expect([{a: 1}]).to.deep.include({a: 2})",
            Failed("expected [ { a: 1 } ] to deep include { a: 2 }"),
        ),
        ("pm.expect({a: 1, b: 2}).to.include({a: 1})", Passed),
        (
            "pm.expect({a: 1}).to.include({b: 2})",
            Failed("expected { a: 1 } to have property 'b'"),
        ),
        (
            "pm.expect({a: 1}).to.include({a: 2})",
            Failed("expected { a: 1 } to have property 'a' of 2, but got 1"),
        ),
        ("pm.expect({a: 1}).to.not.include({b: 2})", Passed),
        (
            "pm.expect({a: 1}).to.not.include({a: 1})",
            Failed("expected { a: 1 } to not have property 'a' of 1"),
        ),
        (
            "pm.expect('abc').to.not.include('z'); pm.expect([1]).to.not.include(2)",
            Passed,
        ),
        (
            "pm.expect('abc').to.not.include('a')",
            Failed("expected 'abc' to not include 'a'"),
        ),
        (
            "pm.expect(new Set([1])).to.include(1); pm.expect(new Map([['a', 1]])).to.include(1)",
            Passed,
        ),
        // property
        (
            "pm.expect({a: 1}).to.have.property('a'); pm.expect({a: 1}).to.have.property('a', 1)",
            Passed,
        ),
        (
            "pm.expect({a: 1}).to.have.property('b')",
            Failed("expected { a: 1 } to have property 'b'"),
        ),
        (
            "pm.expect({a: 1}).to.have.property('a', 2)",
            Failed("expected { a: 1 } to have property 'a' of 2, but got 1"),
        ),
        (
            "pm.expect({a: 1}).to.not.have.property('a')",
            Failed("expected { a: 1 } to not have property 'a'"),
        ),
        (
            "pm.expect({a: 1}).to.not.have.property('b'); pm.expect({a: 1}).to.not.have.property('a', 2)",
            Passed,
        ),
        (
            "pm.expect({a: 1}).to.not.have.property('a', 1)",
            Failed("expected { a: 1 } to not have property 'a' of 1"),
        ),
        ("pm.expect({a: 1}).to.have.own.property('a')", Passed),
        (
            "pm.expect([]).to.have.property('length', 0); pm.expect([]).to.not.have.own.property('push')",
            Passed,
        ),
        (
            "pm.expect([]).to.have.own.property('push')",
            Failed("expected [] to have own property 'push'"),
        ),
        (
            "pm.expect({a: {b: 1}}).to.have.deep.property('a', {b: 1})",
            Passed,
        ),
        (
            "pm.expect({a: {b: 1}}).to.have.property('a', {b: 1})",
            Failed("expected { a: { b: 1 } } to have property 'a' of { b: 1 }, but got { b: 1 }"),
        ),
        (
            "pm.expect({a: {b: 1}}).to.have.property('a').that.deep.equals({b: 1})",
            Passed,
        ),
        (
            "pm.expect({a: 1}).to.have.property('a').that.equals(2)",
            Failed("expected 1 to equal 2"),
        ),
        (
            "pm.expect(undefined).to.have.property('a')",
            Failed("Target cannot be null or undefined."),
        ),
        // keys
        (
            "pm.expect({a: 1, b: 2}).to.have.keys('a', 'b'); pm.expect({a: 1, b: 2}).to.have.keys(['b', 'a'])",
            Passed,
        ),
        (
            "pm.expect({a: 1, b: 2}).to.have.keys('a')",
            Failed("expected { a: 1, b: 2 } to have key 'a'"),
        ),
        (
            "pm.expect({a: 1}).to.have.keys('a', 'b')",
            Failed("expected { a: 1 } to have keys 'a', 'b'"),
        ),
        (
            "pm.expect({a: 1, b: 2}).to.have.any.keys('a', 'z'); pm.expect({a: 1}).to.have.key('a')",
            Passed,
        ),
        (
            "pm.expect({a: 1}).to.have.any.keys('y', 'z')",
            Failed("expected { a: 1 } to have any keys 'y', 'z'"),
        ),
        (
            "pm.expect({a: 1, b: 2}).to.include.all.keys('a'); pm.expect({a: 1, b: 2}).to.contain.keys('b')",
            Passed,
        ),
        (
            "pm.expect({a: 1}).to.contain.keys('b')",
            Failed("expected { a: 1 } to contain key 'b'"),
        ),
        (
            "pm.expect({a: 1}).to.not.have.keys('b'); pm.expect({a: 1, b: 2}).to.not.have.keys('a')",
            Passed,
        ),
        (
            "pm.expect({a: 1}).to.not.have.keys('a')",
            Failed("expected { a: 1 } to not have key 'a'"),
        ),
        ("pm.expect(new Map([['k', 1]])).to.have.keys('k')", Passed),
        (
            "pm.expect({1: 'x'}).to.have.keys(1); pm.expect([5, 6]).to.have.keys(0, 1)",
            Passed,
        ),
        // chains after a callable getter (a function's own `length`/`name` must not shadow)
        (
            "pm.expect([1, 2]).to.be.an('array').that.has.length(2)",
            Passed,
        ),
        (
            "pm.expect([1, 2]).to.be.an('array').with.length.above(1)",
            Passed,
        ),
        (
            "pm.expect([1, 2]).to.include(1).and.have.lengthOf(2)",
            Passed,
        ),
        (
            "pm.expect('ab').to.be.a('string').with.length.above(1)",
            Passed,
        ),
        (
            "pm.expect([1, 2]).to.be.an('array').that.has.length(3)",
            Failed("expected [ 1, 2 ] to have a length of 3 but got 2"),
        ),
        (
            "pm.expect({a: 1, b: [1]}).to.include.keys('a').and.have.property('b').with.length(1)",
            Passed,
        ),
        (
            "pm.expect({a: [1, 2]}).to.have.property('a').that.is.an('array').with.lengthOf(2)",
            Passed,
        ),
        (
            "pm.expect([1, 2]).to.have.length.above(1).and.have.length(2)",
            Passed,
        ),
        // members
        ("pm.expect([1, 2, 3]).to.have.members([3, 2, 1])", Passed),
        (
            "pm.expect([1, 2]).to.have.members([1, 3])",
            Failed("expected [ 1, 2 ] to have the same members as [ 1, 3 ]"),
        ),
        (
            "pm.expect([1, 2]).to.have.members([1])",
            Failed("expected [ 1, 2 ] to have the same members as [ 1 ]"),
        ),
        (
            "pm.expect([1, 2, 3]).to.include.members([3, 1]); pm.expect([{a: 1}]).to.have.deep.members([{a: 1}])",
            Passed,
        ),
        (
            "pm.expect([1]).to.include.members([1, 2])",
            Failed("expected [ 1 ] to be a superset of [ 1, 2 ]"),
        ),
        (
            "pm.expect([{a: 1}]).to.have.members([{a: 1}])",
            Failed("expected [ { a: 1 } ] to have the same members as [ { a: 1 } ]"),
        ),
        ("pm.expect([1]).to.not.have.members([2])", Passed),
        (
            "pm.expect(1).to.have.members([1])",
            Failed("expected 1 to be an array"),
        ),
        // oneOf, string
        ("pm.expect(2).to.be.oneOf([1, 2])", Passed),
        (
            "pm.expect(4).to.be.oneOf([1, 2])",
            Failed("expected 4 to be one of [ 1, 2 ]"),
        ),
        (
            "pm.expect(1).to.not.be.oneOf([1, 2])",
            Failed("expected 1 to not be one of [ 1, 2 ]"),
        ),
        ("pm.expect('hello').to.have.string('ell')", Passed),
        (
            "pm.expect('hello').to.have.string('z')",
            Failed("expected 'hello' to contain 'z'"),
        ),
        (
            "pm.expect(5).to.have.string('5')",
            Failed("expected 5 to be a string"),
        ),
        // values
        (
            "pm.expect(1).to.be.ok; pm.expect(0).to.not.be.ok; pm.expect('').to.not.be.ok",
            Passed,
        ),
        ("pm.expect(0).to.be.ok", Failed("expected 0 to be truthy")),
        (
            "pm.expect(1).to.not.be.ok",
            Failed("expected 1 to be falsy"),
        ),
        (
            "pm.expect(true).to.be.true; pm.expect(false).to.be.false; pm.expect(1).to.not.be.true",
            Passed,
        ),
        ("pm.expect(1).to.be.true", Failed("expected 1 to be true")),
        (
            "pm.expect(true).to.not.be.true",
            Failed("expected true to not be true"),
        ),
        ("pm.expect(0).to.be.false", Failed("expected 0 to be false")),
        (
            "pm.expect(null).to.be.null; pm.expect(undefined).to.be.undefined; pm.expect(NaN).to.be.NaN",
            Passed,
        ),
        (
            "pm.expect(undefined).to.be.null",
            Failed("expected undefined to be null"),
        ),
        (
            "pm.expect(null).to.be.undefined",
            Failed("expected null to be undefined"),
        ),
        ("pm.expect(1).to.be.NaN", Failed("expected 1 to be NaN")),
        ("pm.expect('NaN').to.not.be.NaN", Passed),
        (
            "pm.expect(0).to.exist; pm.expect(null).to.not.exist; pm.expect(undefined).to.not.exist",
            Passed,
        ),
        ("pm.expect(null).to.exist", Failed("expected null to exist")),
        (
            "pm.expect(1).to.not.exist",
            Failed("expected 1 to not exist"),
        ),
        (
            "pm.expect('').to.be.empty; pm.expect([]).to.be.empty; pm.expect({}).to.be.empty",
            Passed,
        ),
        (
            "pm.expect(new Map()).to.be.empty; pm.expect(new Set([1])).to.not.be.empty",
            Passed,
        ),
        (
            "pm.expect([1]).to.be.empty",
            Failed("expected [ 1 ] to be empty"),
        ),
        (
            "pm.expect({a: 1}).to.be.empty",
            Failed("expected { a: 1 } to be empty"),
        ),
        (
            "pm.expect([]).to.not.be.empty",
            Failed("expected [] to not be empty"),
        ),
        (
            "pm.expect(5).to.be.empty",
            Failed("TypeError: .empty was passed non-string primitive 5"),
        ),
        // numbers
        (
            "pm.expect(3).to.be.above(2); pm.expect(3).to.gt(2); pm.expect(3).to.be.greaterThan(2)",
            Passed,
        ),
        (
            "pm.expect(2).to.be.above(2)",
            Failed("expected 2 to be above 2"),
        ),
        (
            "pm.expect(3).to.not.be.above(2)",
            Failed("expected 3 to be at most 2"),
        ),
        (
            "pm.expect(2).to.be.at.least(2); pm.expect(2).to.gte(1)",
            Passed,
        ),
        (
            "pm.expect(1).to.be.at.least(2)",
            Failed("expected 1 to be at least 2"),
        ),
        (
            "pm.expect(2).to.not.be.at.least(2)",
            Failed("expected 2 to be below 2"),
        ),
        (
            "pm.expect(1).to.be.below(2); pm.expect(1).to.lt(2); pm.expect(1).to.be.lessThan(2)",
            Passed,
        ),
        (
            "pm.expect(2).to.be.below(2)",
            Failed("expected 2 to be below 2"),
        ),
        (
            "pm.expect(1).to.not.be.below(2)",
            Failed("expected 1 to be at least 2"),
        ),
        (
            "pm.expect(2).to.be.at.most(2); pm.expect(2).to.lte(3)",
            Passed,
        ),
        (
            "pm.expect(3).to.be.at.most(2)",
            Failed("expected 3 to be at most 2"),
        ),
        (
            "pm.expect(2).to.be.within(1, 3); pm.expect(1).to.be.within(1, 1)",
            Passed,
        ),
        (
            "pm.expect(5).to.be.within(1, 3)",
            Failed("expected 5 to be within 1..3"),
        ),
        (
            "pm.expect(2).to.not.be.within(1, 3)",
            Failed("expected 2 to not be within 1..3"),
        ),
        (
            "pm.expect('a').to.be.above(1)",
            Failed("expected 'a' to be a number"),
        ),
        // length
        (
            "pm.expect([1, 2]).to.have.length(2); pm.expect('ab').to.have.lengthOf(2)",
            Passed,
        ),
        ("pm.expect(new Set([1])).to.have.length(1)", Passed),
        (
            "pm.expect([1]).to.have.length(2)",
            Failed("expected [ 1 ] to have a length of 2 but got 1"),
        ),
        (
            "pm.expect([1]).to.not.have.length(1)",
            Failed("expected [ 1 ] to not have a length of 1"),
        ),
        (
            "pm.expect([1, 2, 3]).to.have.length.above(2); pm.expect([1]).to.have.lengthOf.below(2)",
            Passed,
        ),
        ("pm.expect([1, 2, 3]).to.have.length.within(1, 3)", Passed),
        (
            "pm.expect([1]).to.have.length.above(2)",
            Failed("expected [ 1 ] to have a length above 2 but got 1"),
        ),
        (
            "pm.expect([1]).to.have.length.within(2, 3)",
            Failed("expected [ 1 ] to have a length within 2..3 but got 1"),
        ),
        (
            "pm.expect(5).to.have.length(1)",
            Failed("expected 5 to have property 'length'"),
        ),
        // match
        (
            "pm.expect('abc').to.match(/b/); pm.expect('abc').to.matches(/^a/g); pm.expect('abc').to.not.match(/z/)",
            Passed,
        ),
        (
            "pm.expect('abc').to.match(/z/)",
            Failed("expected 'abc' to match /z/"),
        ),
        (
            "pm.expect('abc').to.not.match(/b/)",
            Failed("expected 'abc' to not match /b/"),
        ),
        // a global regex is not stateful across calls
        (
            "const re = /b/g; pm.expect('abc').to.match(re); pm.expect('abc').to.match(re)",
            Passed,
        ),
        // message prefix and value formatting
        (
            "pm.expect(1, 'status').to.equal(2)",
            Failed("status: expected 1 to equal 2"),
        ),
        (
            "pm.expect({a: 'x', 'b-c': [1, null], d: undefined}).to.equal(1)",
            Failed("expected { a: 'x', 'b-c': [ 1, null ], d: undefined } to equal 1"),
        ),
        (
            "pm.expect(-0).to.equal(1)",
            Failed("expected -0 to equal 1"),
        ),
        (
            "pm.expect(\"it's\").to.equal('x')",
            Failed("expected 'it\\'s' to equal 'x'"),
        ),
        (
            "const o = {}; o.self = o; pm.expect(o).to.equal(1)",
            Failed("expected { self: [Circular] } to equal 1"),
        ),
        (
            "pm.expect({a: {b: {c: {d: 1}}}}).to.equal(1)",
            Failed("expected { a: { b: { c: [Object] } } } to equal 1"),
        ),
        (
            "pm.expect(new Map([['a', 1]])).to.equal(1)",
            Failed("expected Map { 'a' => 1 } to equal 1"),
        ),
        (
            "class P { constructor() { this.x = 1 } }; pm.expect(new P()).to.equal(1)",
            Failed("expected P { x: 1 } to equal 1"),
        ),
        (
            "pm.expect(function foo() {}).to.equal(1)",
            Failed("expected [Function: foo] to equal 1"),
        ),
        (
            "pm.expect(/x/g).to.equal(1)",
            Failed("expected /x/g to equal 1"),
        ),
        (
            "pm.expect(new Date(0)).to.equal(1)",
            Failed("expected 1970-01-01T00:00:00.000Z to equal 1"),
        ),
        // not a function outside the subset
        (
            "pm.expect(1).to.be.closeTo(1, 1)",
            Failed("TypeError: not a function"),
        ),
    ];
    run_table(None, &rows);
}

#[test]
fn deep_equality_cases() {
    let rows: Vec<(&str, Expect)> = vec![
        ("pm.expect({a: 1, b: 2}).to.eql({b: 2, a: 1})", Passed),
        (
            "pm.expect({a: 1}).to.eql({a: 1, b: 2})",
            Failed("expected { a: 1 } to deeply equal { a: 1, b: 2 }"),
        ),
        (
            "pm.expect({a: 1, b: 2}).to.eql({a: 1, c: 2})",
            Failed("expected { a: 1, b: 2 } to deeply equal { a: 1, c: 2 }"),
        ),
        (
            "pm.expect({a: [1, [2, {b: 3}]]}).to.eql({a: [1, [2, {b: 3}]]})",
            Passed,
        ),
        (
            "pm.expect({a: [1, [2, {b: 3}]]}).to.eql({a: [1, [2, {b: 4}]]})",
            Failed(
                "expected { a: [ 1, [ 2, [Object] ] ] } to deeply equal { a: [ 1, [ 2, [Object] ] ] }",
            ),
        ),
        (
            "pm.expect([1, 2]).to.eql([2, 1])",
            Failed("expected [ 1, 2 ] to deeply equal [ 2, 1 ]"),
        ),
        (
            "pm.expect(NaN).to.eql(NaN); pm.expect([NaN]).to.eql([NaN]); pm.expect({a: NaN}).to.eql({a: NaN})",
            Passed,
        ),
        (
            "pm.expect(0).to.eql(-0)",
            Failed("expected 0 to deeply equal -0"),
        ),
        (
            "pm.expect(-0).to.eql(0)",
            Failed("expected -0 to deeply equal 0"),
        ),
        (
            "pm.expect([0]).to.eql([-0])",
            Failed("expected [ 0 ] to deeply equal [ -0 ]"),
        ),
        ("pm.expect(-0).to.eql(-0)", Passed),
        ("pm.expect(new Date(5)).to.eql(new Date(5))", Passed),
        (
            "pm.expect(new Date(5)).to.eql(new Date(6))",
            Failed("expected 1970-01-01T00:00:00.005Z to deeply equal 1970-01-01T00:00:00.006Z"),
        ),
        ("pm.expect(new Date(NaN)).to.eql(new Date(NaN))", Passed),
        ("pm.expect(/a/gi).to.eql(/a/gi)", Passed),
        (
            "pm.expect(/a/g).to.eql(/a/i)",
            Failed("expected /a/g to deeply equal /a/i"),
        ),
        (
            "pm.expect(/a/).to.eql(/b/)",
            Failed("expected /a/ to deeply equal /b/"),
        ),
        (
            "const a = {n: 1}; a.self = a; const b = {n: 1}; b.self = b; pm.expect(a).to.eql(b)",
            Passed,
        ),
        (
            "const a = {n: 1}; a.self = a; const b = {n: 2}; b.self = b; pm.expect(a).to.eql(b)",
            Failed(
                "expected { n: 1, self: [Circular] } to deeply equal { n: 2, self: [Circular] }",
            ),
        ),
        (
            "pm.expect([1, 2]).to.eql({0: 1, 1: 2})",
            Failed("expected [ 1, 2 ] to deeply equal { '0': 1, '1': 2 }"),
        ),
        (
            "pm.expect({0: 1, 1: 2}).to.eql([1, 2])",
            Failed("expected { '0': 1, '1': 2 } to deeply equal [ 1, 2 ]"),
        ),
        // deep-eql walks array indexes, so a hole equals undefined
        ("pm.expect([1, , 3]).to.eql([1, undefined, 3])", Passed),
        (
            "pm.expect([1, , 3]).to.eql([1, 2, 3])",
            Failed("expected [ 1, undefined, 3 ] to deeply equal [ 1, 2, 3 ]"),
        ),
        (
            "pm.expect([1, , 3]).to.eql([1, 3])",
            Failed("expected [ 1, undefined, 3 ] to deeply equal [ 1, 3 ]"),
        ),
        (
            "pm.expect(null).to.eql(undefined)",
            Failed("expected null to deeply equal undefined"),
        ),
        (
            "pm.expect(undefined).to.eql(null)",
            Failed("expected undefined to deeply equal null"),
        ),
        (
            "pm.expect(null).to.eql(null); pm.expect(undefined).to.eql(undefined)",
            Passed,
        ),
        (
            "pm.expect({a: undefined}).to.eql({})",
            Failed("expected { a: undefined } to deeply equal {}"),
        ),
        (
            "pm.expect(1).to.eql('1')",
            Failed("expected 1 to deeply equal '1'"),
        ),
        (
            "pm.expect(new Set([1, {a: 1}])).to.eql(new Set([{a: 1}, 1]))",
            Passed,
        ),
        (
            "pm.expect(new Map([['a', {b: 1}]])).to.eql(new Map([['a', {b: 1}]]))",
            Passed,
        ),
        (
            "pm.expect(new Map([['a', 1]])).to.eql(new Map([['a', 2]]))",
            Failed("expected Map { 'a' => 1 } to deeply equal Map { 'a' => 2 }"),
        ),
        (
            "pm.expect(new Set([1])).to.eql([1])",
            Failed("expected Set { 1 } to deeply equal [ 1 ]"),
        ),
        (
            "pm.expect(new Uint8Array([1, 2])).to.eql(new Uint8Array([1, 2]))",
            Passed,
        ),
        (
            "pm.expect({a: 1}).to.eql(Object.create({a: 1}))",
            Failed("expected { a: 1 } to deeply equal {}"),
        ),
    ];
    run_table(None, &rows);
}

const BODY: &str = r#"{"id":7}"#;

#[test]
fn response_assertions_table() {
    let json = &[
        ("Content-Type", "application/problem+json; charset=utf-8"),
        ("X-Count", "3"),
    ];
    let rows: Vec<(&str, Expect)> = vec![
        ("pm.response.to.have.status(404)", Passed),
        (
            "pm.response.to.have.status(200)",
            Failed("expected response to have status code 200 but got 404"),
        ),
        ("pm.response.to.have.status('Not Found')", Passed),
        (
            "pm.response.to.have.status('OK')",
            Failed("expected response to have status reason 'OK' but got 'Not Found'"),
        ),
        (
            "pm.response.to.not.have.status(500); pm.response.to.not.have.status('OK')",
            Passed,
        ),
        (
            "pm.response.to.not.have.status(404)",
            Failed("expected response to not have status code 404"),
        ),
        (
            "pm.response.to.not.have.status('Not Found')",
            Failed("expected response to not have status reason 'Not Found'"),
        ),
        (
            "pm.response.to.have.header('X-Count'); pm.response.to.have.header('x-count')",
            Passed,
        ),
        (
            "pm.response.to.have.header('X-Missing')",
            Failed("expected response to have header 'X-Missing'"),
        ),
        (
            "pm.response.to.have.header('X-Count', '3'); pm.response.to.have.header('X-COUNT', 3)",
            Passed,
        ),
        (
            "pm.response.to.have.header('X-Count', '4')",
            Failed("expected response to have header 'X-Count' with value '4' but got '3'"),
        ),
        (
            "pm.response.to.have.header('X-Missing', '4')",
            Failed("expected response to have header 'X-Missing' with value '4'"),
        ),
        (
            "pm.response.to.not.have.header('X-Missing'); pm.response.to.not.have.header('X-Count', '4')",
            Passed,
        ),
        (
            "pm.response.to.not.have.header('X-Count')",
            Failed("expected response to not have header 'X-Count'"),
        ),
        ("pm.response.to.have.body('{\"id\":7}')", Passed),
        (
            "pm.response.to.have.body('x')",
            Failed("expected response to have body 'x' but got '{\"id\":7}'"),
        ),
        ("pm.response.to.not.have.body('x')", Passed),
        ("pm.response.to.have.jsonBody()", Passed),
        (
            "pm.response.to.not.have.jsonBody()",
            Failed("expected response to not have a JSON body"),
        ),
        (
            "pm.response.to.be.notFound; pm.response.to.be.error; pm.response.to.be.clientError",
            Passed,
        ),
        (
            "pm.response.to.be.ok",
            Failed("expected response to be ok but got status 404"),
        ),
        (
            "pm.response.to.be.success",
            Failed("expected response to be ok but got status 404"),
        ),
        (
            "pm.response.to.not.be.ok; pm.response.to.not.be.serverError; pm.response.to.not.be.success",
            Passed,
        ),
        (
            "pm.response.to.be.serverError",
            Failed("expected response to be a server error but got status 404"),
        ),
        (
            "pm.response.to.not.be.notFound",
            Failed("expected response to not be not found"),
        ),
        (
            "pm.response.to.be.unauthorized",
            Failed("expected response to be unauthorized but got status 404"),
        ),
        (
            "pm.response.to.be.forbidden",
            Failed("expected response to be forbidden but got status 404"),
        ),
        (
            "pm.response.to.be.badRequest",
            Failed("expected response to be a bad request but got status 404"),
        ),
        ("pm.response.to.be.json", Passed),
        (
            "pm.response.to.have.status(404).and.have.header('X-Count')",
            Passed,
        ),
        // `to` is fresh at each access
        (
            "pm.response.to.not.have.status(500); pm.response.to.have.status(404)",
            Passed,
        ),
    ];
    run_table(Some(response(404, "Not Found", json, BODY)), &rows);

    let rows: Vec<(&str, Expect)> = vec![
        ("pm.response.to.be.ok; pm.response.to.be.success", Passed),
        ("pm.response.to.have.status(204)", Passed),
        ("pm.response.to.not.be.error", Passed),
        (
            "pm.response.to.be.json",
            Failed("expected response to be JSON but got no Content-Type"),
        ),
        (
            "pm.response.to.have.jsonBody()",
            Failed("expected response to have a JSON body"),
        ),
        ("pm.response.to.have.body('')", Passed),
    ];
    run_table(Some(response(204, "No Content", &[], "")), &rows);

    let rows: Vec<(&str, Expect)> = vec![
        (
            "pm.response.to.be.json",
            Failed("expected response to be JSON but got Content-Type 'text/plain'"),
        ),
        (
            "pm.response.to.be.serverError; pm.response.to.be.error",
            Passed,
        ),
        ("pm.response.to.have.status(500)", Passed),
    ];
    run_table(
        Some(response(
            500,
            "Internal Server Error",
            &[("content-type", "text/plain")],
            "oops",
        )),
        &rows,
    );

    let rows: Vec<(&str, Expect)> = vec![
        (
            "pm.response.to.be.unauthorized; pm.response.to.be.clientError",
            Passed,
        ),
        (
            "pm.response.to.be.json; pm.response.to.have.jsonBody()",
            Passed,
        ),
    ];
    run_table(
        Some(response(
            401,
            "Unauthorized",
            &[("Content-Type", "APPLICATION/JSON")],
            "[]",
        )),
        &rows,
    );

    let rows: Vec<(&str, Expect)> = vec![(
        "pm.response.to.be.forbidden; pm.response.to.be.error",
        Passed,
    )];
    run_table(Some(response(403, "Forbidden", &[], "")), &rows);
    let rows: Vec<(&str, Expect)> = vec![("pm.response.to.be.badRequest", Passed)];
    run_table(Some(response(400, "Bad Request", &[], "")), &rows);
}

#[test]
fn pre_phase_has_no_response_assertions() {
    let rows: Vec<(&str, Expect)> = vec![
        ("pm.expect(1).to.equal(1)", Passed),
        (
            "pm.response.to.be.ok",
            Failed("TypeError: cannot read property 'to' of undefined"),
        ),
    ];
    run_table(None, &rows);
}

#[test]
fn response_to_is_not_enumerable() {
    let rows: Vec<(&str, Expect)> = vec![(
        "pm.expect(Object.keys(pm.response)).to.not.include('to'); pm.expect(JSON.stringify(pm.response)).to.not.include('to')",
        Passed,
    )];
    run_table(Some(response(200, "OK", &[], "")), &rows);
}
