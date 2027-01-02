"""Probe 2632: what the app holds, and (with PROBE_SYMBOLS=1) how XCTest asks it for idle animations."""

import os
import re

import lldb

WINDOWS = (
    'id ws = (id)[(id)NSClassFromString(@"UIWindow") performSelector:(SEL)NSSelectorFromString('
    '@"allWindowsIncludingInternalWindows:onlyVisibleWindows:") withObject:(id)1 withObject:(id)0]; '
)

LAYERS = (
    "NSMutableString *out = (NSMutableString *)[NSMutableString new]; "
    "NSMutableArray *st = (NSMutableArray *)[NSMutableArray new]; " + WINDOWS + "for (id w in (NSArray *)ws) "
    "{ (void)[st addObject:(id)[w layer]]; } "
    "while ((unsigned long)[st count]) { id l = (id)[st lastObject]; (void)[st removeLastObject]; "
    "for (id k in (NSArray *)[l animationKeys]) { id a = (id)[l animationForKey:k]; "
    '(void)[out appendFormat:@"ANIMATION %@ class=%@ keyPath=%@ duration=%@ repeat=%@ removed=%@ delegate=%@ speed=%@\\n", '
    'k, (id)[a class], (id)[a valueForKey:@"keyPath"], (id)[a valueForKey:@"duration"], '
    '(id)[a valueForKey:@"repeatCount"], (id)[a valueForKey:@"removedOnCompletion"], '
    '(id)[a valueForKey:@"delegate"], (id)[l valueForKey:@"speed"]]; '
    "id chain = l; int from = 0; while (chain) { "
    '(void)[out appendFormat:@"  %s <%@ %p> of <%@ %p> frame=%@\\n", from ? "in source" : "in", (id)[chain class], chain, '
    '(id)[(id)[chain delegate] class], (id)[chain delegate], (id)[chain valueForKey:@"frame"]]; '
    "chain = (id)[chain superlayer]; "
    'if (!chain && !from) { from = 1; chain = (id)[a valueForKey:@"sourceLayer"]; } } } '
    "id subs = (id)[l sublayers]; if (subs) (void)[st addObjectsFromArray:(NSArray *)subs]; } out"
)

TREES = (
    "NSMutableString *out = (NSMutableString *)[NSMutableString new]; " + WINDOWS + "for (id w in (NSArray *)ws) "
    '{ (void)[out appendString:(id)[w performSelector:(SEL)NSSelectorFromString(@"recursiveDescription")]]; '
    '(void)[out appendString:@"\\n\\n"]; } out'
)

def run(debugger, command):
    result = lldb.SBCommandReturnObject()
    debugger.GetCommandInterpreter().HandleCommand(command, result)
    return (result.GetOutput() or "") + (result.GetError() or "")


def objc(debugger, text):
    return run(debugger, "expr -l objc -O -- " + text)


def resolved(debugger, text):
    target = debugger.GetSelectedTarget()
    names = {}

    def name(match):
        if match[1] not in names:
            address = target.ResolveLoadAddress(int(match[1], 16) - 1)
            names[match[1]] = address.GetFunction().GetName() or address.GetSymbol().GetName() or match[1]
        return "\n            " + names[match[1]]

    return re.sub(r" ?@(0x[0-9a-f]+)", name, text)


def section(name, text):
    print("\n==== " + name + "\n" + text, flush=True)


def __lldb_init_module(debugger, _):
    debugger.SetAsync(False)
    run(debugger, "expr -l objc -- @import UIKit")
    run(debugger, "expr -l objc -- @import QuartzCore")
    section("animations", objc(debugger, LAYERS))
    text = objc(
        debugger,
        '(id)[(id)NSClassFromString(@"NgtIdleProbe") performSelector:(SEL)NSSelectorFromString(@"report")]',
    )
    section("report", resolved(debugger, text))
    for state in sorted(set(re.findall(r"OPEN state=(0x[0-9a-f]+)", text))):
        section(
            "state " + state,
            objc(debugger, '(id)[(id)%s performSelector:(SEL)NSSelectorFromString(@"_ivarDescription")]' % state),
        )
    section("trees", objc(debugger, TREES))
    section("threads", run(debugger, "thread backtrace all -c 30"))
    if os.environ.get("PROBE_SYMBOLS") == "1":
        symbols(debugger)
    run(debugger, "detach")


def symbols(debugger):
    for name in (
        "+[UIView(Animation) _performWithAnimation:]",
        "+[UIView(Animation) setAnimationsEnabled:]",
        "+[UIView(Animation) areAnimationsEnabled]",
        "+[UIView setAnimationsEnabled:]",
        "+[UIView areAnimationsEnabled]",
    ):
        section(name, run(debugger, "disassemble -n '" + name + "'"))
