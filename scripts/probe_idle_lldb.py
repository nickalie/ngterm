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

CLASSES = (
    "NSMutableString *out = (NSMutableString *)[NSMutableString new]; unsigned int n = 0; "
    "Class *cs = (Class *)(void *)objc_copyClassList(&n); for (unsigned int i = 0; i < n; i++) { "
    "const char *s = (const char *)class_getName(cs[i]); "
    'if ((char *)strstr(s, "InProcessAnimation") || (char *)strstr(s, "AnimationsIdle") || '
    '(char *)strstr(s, "AnimationIdle") || ((char *)strstr(s, "XCT") && (char *)strstr(s, "nimation")) || '
    '((char *)strstr(s, "XCT") && (char *)strstr(s, "Idle"))) '
    '(void)[out appendFormat:@"%s\\n", s]; } out'
)


def run(debugger, command):
    result = lldb.SBCommandReturnObject()
    debugger.GetCommandInterpreter().HandleCommand(command, result)
    return (result.GetOutput() or "") + (result.GetError() or "")


def objc(debugger, text):
    return run(debugger, "expr -l objc -O -- " + text)


def section(name, text):
    print("\n==== " + name + "\n" + text, flush=True)


def __lldb_init_module(debugger, _):
    debugger.SetAsync(False)
    run(debugger, "expr -l objc -- @import UIKit")
    run(debugger, "expr -l objc -- @import QuartzCore")
    section("animations", objc(debugger, LAYERS))
    names = objc(debugger, CLASSES)
    section("classes", names)
    for name in sorted(set(re.findall(r"^[\w.$]+$", names, re.M))):
        about = objc(
            debugger,
            '(id)[(id)NSClassFromString(@"%s") performSelector:(SEL)NSSelectorFromString(@"_methodDescription")]' % name,
        )
        section("methods of " + name, about)
        for selector in sorted(set(re.findall(r"\+ \([^)]*\) ((?:shared|default|current)\w*);", about))):
            section(
                name + " " + selector,
                objc(
                    debugger,
                    '(id)[(id)[(id)NSClassFromString(@"%s") performSelector:(SEL)NSSelectorFromString(@"%s")] '
                    'performSelector:(SEL)NSSelectorFromString(@"_ivarDescription")]' % (name, selector),
                ),
            )
    section("trees", objc(debugger, TREES))
    section("threads", run(debugger, "thread backtrace all -c 30"))
    if os.environ.get("PROBE_SYMBOLS") == "1":
        symbols(debugger)
    run(debugger, "detach")


def symbols(debugger):
    target = debugger.GetSelectedTarget()
    found = []
    for module in target.module_iter():
        name = module.GetFileSpec().GetFilename() or ""
        if name in ("XCTAutomationSupport", "XCTestSupport", "AutomationMode"):
            everything = sorted({s.GetName() for s in module if s.GetName()})
            section("symbols of " + name, "\n".join(everything))
            found += [(name, s) for s in everything if re.search("nimation|Idle|uiesc", s)]
    for name in ("UIKitCore", "AnimationKit", "QuartzCore"):
        text = run(
            debugger,
            "image lookup -r -n 'nimations?(Are)?Idle|Idle.*nimation|InProcessAnimationManager|nimationsInProgress|"
            "nimationTrack' " + name,
        )
        section("names in " + name, text)
        for line in text.splitlines():
            match = re.search(r"Summary: \w+`(.+?)(?: \+ \d+)?$", line)
            if match and re.search("Idle|InProgress|haredManager|erformAfter|ompletion|dvance|isplayLink", match[1]):
                found.append((name, match[1]))
    for name, symbol in found[:220]:
        section(name + " " + symbol, run(debugger, "disassemble -n '" + symbol.replace("'", "") + "'")[:9000])
