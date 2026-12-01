"""Focused tests for the g4_to_nautilus parser's sequence/group handling.

Run with: python3 tools/test_g4_to_nautilus.py
"""

import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from g4_to_nautilus import Group, parse, tokenize


def parse_rules(text):
    return parse(tokenize(text))


def test_simple_alternatives():
    rules = parse_rules("grammar T; a: 'x' | 'y' ;")
    assert len(rules) == 1
    assert rules[0].alternatives == [[("lit", "x")], [("lit", "y")]]


def test_group_with_suffix():
    rules = parse_rules("grammar T; a: ('x' | 'y')+ b ;")
    seq = rules[0].alternatives[0]
    assert seq[0][0] == "group"
    group = seq[0][1]
    assert isinstance(group, Group)
    assert group.alternatives == [[("lit", "x")], [("lit", "y")]]
    assert group.suffix == "+"
    assert seq[1] == ("ref", "b")


def test_group_without_suffix():
    rules = parse_rules("grammar T; a: ('x')? ;")
    group = rules[0].alternatives[0][0][1]
    assert group.suffix == "?"
    assert group.alternatives == [[("lit", "x")]]


def test_nested_group_rejected():
    try:
        parse_rules("grammar T; a: (('x')) ;")
    except SyntaxError as e:
        assert "nested groups are not supported" in str(e)
    else:
        raise AssertionError("nested group was accepted")


def test_truncated_group_rejected():
    try:
        parse_rules("grammar T; a: ('x' | ;")
    except (SyntaxError, IndexError):
        pass
    else:
        raise AssertionError("truncated group was accepted")


def test_unexpected_token_in_rule_body():
    try:
        parse_rules("grammar T; a: 'x' ) ;")
    except SyntaxError as e:
        assert "in rule body" in str(e)
    else:
        raise AssertionError("bad token in rule body was accepted")


def test_sets_and_refs():
    rules = parse_rules("grammar T; a: [ab] b c ;")
    assert rules[0].alternatives == [
        [("set", {"a", "b"}), ("ref", "b"), ("ref", "c")]
    ]


if __name__ == "__main__":
    for name, fn in sorted(list(globals().items())):
        if name.startswith("test_"):
            fn()
            print(f"{name}: ok")
