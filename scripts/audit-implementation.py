#!/usr/bin/env python3
"""Compare the implementation plan with GitHub without mutating tickets.

Run from the repository root:
    python3 scripts/audit-implementation.py --root . --github --output .audit/queue.json

Exit 1 means metadata drift. Exit 2 means invalid input or a failed query.
"""
import argparse
import hashlib
import json
import re
import subprocess
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from graphlib import TopologicalSorter
from pathlib import Path


def run(root, *args):
    result = subprocess.run(args, cwd=root, text=True, capture_output=True, timeout=60)
    if result.returncode:
        raise RuntimeError(f"{args[0]} query failed: {result.stderr.strip() or f'exit {result.returncode}'}")
    return result.stdout


def load_plan(root):
    text = (root / 'docs/implementation.md').read_text()
    blocks = re.findall(r'^```json\n(.*?)\n```', text, re.M | re.S)
    if len(blocks) != 1:
        raise ValueError('expected one authoritative ticket JSON block')
    tickets = json.loads(blocks[0])['tickets']
    ids = {t['id'] for t in tickets}
    if len(tickets) != 35 or len(ids) != 35 or ids != {f'T{i:02}' for i in range(1, 36)}:
        raise ValueError('expected T01-T35 exactly once')
    for ticket in tickets:
        dependencies = ticket['depends_on']
        if len(dependencies) != len(set(dependencies)) or not set(dependencies) <= ids:
            raise ValueError(f"invalid dependency references for {ticket['id']}")
    ordered = list(TopologicalSorter({t['id']: t['depends_on'] for t in tickets}).static_order())
    command_rows = re.findall(r'^\| (T\d{2}) \| (`.*) \|$', text, re.M)
    commands = dict(command_rows)
    if len(command_rows) != 35 or set(commands) != ids:
        raise ValueError('acceptance command ownership is incomplete')
    return tickets, ordered, commands


def field(body, heading):
    matches = re.findall(r'^## ' + re.escape(heading) + r'\n(.*?)(?=^## |\Z)', body, re.M | re.S)
    return matches[0].strip() if len(matches) == 1 else None


def inspect(root, github):
    tickets, order, commands = load_plan(root)
    issues = {}
    if github:
        data = json.loads(run(root, 'gh', 'issue', 'list', '--state', 'all', '--limit', '200',
                              '--json', 'number,title,body,state,url'))
        for issue in data:
            match = re.match(r'^\[(T\d{2})\]', issue['title'])
            if match:
                if match[1] in issues:
                    raise ValueError('duplicate GitHub ticket ' + match[1])
                issues[match[1]] = issue
    native_edges = {}
    if github:
        def blockers(pair):
            tid, issue = pair
            data = json.loads(run(root, 'gh', 'api', f"repos/BanTanger/Transly/issues/{issue['number']}/dependencies/blocked_by"))
            return tid, {row['number'] for row in data}
        with ThreadPoolExecutor(max_workers=4) as pool:
            native_edges = dict(pool.map(blockers, issues.items()))
    report = []
    done = {tid for tid, issue in issues.items() if issue['state'] == 'CLOSED'}
    for ticket in tickets:
        tid = ticket['id']
        issue = issues.get(tid)
        drift = []
        if github:
            if not issue:
                drift.append('missing GitHub issue')
            else:
                if issue['title'] != f"[{tid}][{ticket['milestone']}] {ticket['title']}":
                    drift.append('title')
                for key, heading in [('change', 'Change'), ('scope', 'Scope'), ('acceptance', 'Acceptance'), ('design_refs', 'Design refs')]:
                    actual = field(issue['body'], heading)
                    expected = ticket[key]
                    if actual is None:
                        drift.append(key)
                        continue
                    if isinstance(expected, list):
                        actual_lines = [line.strip() for line in actual.splitlines() if line.strip()]
                        if heading == 'Design refs':
                            actual_lines = [line for line in actual_lines if not line.startswith('Milestone:')]
                        if any(not line.startswith('- ') for line in actual_lines):
                            drift.append(key)
                            continue
                        actual_items = [line[2:].strip() for line in actual_lines]
                        if key in ('scope', 'design_refs'):
                            actual_items = [item[1:-1] if item.startswith('`') and item.endswith('`') else item for item in actual_items]
                        if actual_items != expected:
                            drift.append(key)
                    elif expected != actual:
                        drift.append(key)
                dependency_text = field(issue['body'], 'Depends on')
                dependencies = re.findall(r'\bT\d{2}\b', dependency_text or '')
                residue = re.sub(r'T\d{2}|\(#[0-9]+\)|[\s,\-]', '', dependency_text or '')
                if dependency_text is None or dependencies != ticket['depends_on'] or residue not in ('', '无'):
                    drift.append('depends_on')
                footer = f"Milestone: {ticket['milestone']} · Parallel group: {ticket['parallel_group']} · Plan ID: {tid}"
                if re.findall(r'^Milestone:.*$', issue['body'], re.M) != [footer]:
                    drift.append('ticket metadata footer')
                expected_native = {issues[dep]['number'] for dep in ticket['depends_on'] if dep in issues}
                if native_edges.get(tid) != expected_native:
                    drift.append('native_dependencies')
        report.append({'id':tid, 'issue':issue['number'] if issue else None,
                       'state':issue['state'] if issue else 'UNKNOWN',
                       'depends_on':ticket['depends_on'],
                       'ready_by_plan_dependencies':all(d in done for d in ticket['depends_on']),
                       'verification':'NOT VERIFIED BY THIS AUDIT',
                       'acceptance_commands':commands[tid], 'drift':drift})
    return {'generated_at':datetime.now(timezone.utc).isoformat(), 'root':str(root),
            'plan_sha256':hashlib.sha256((root/'docs/implementation.md').read_bytes()).hexdigest(),
            'head':run(root,'git','rev-parse','HEAD').strip(), 'topological_order':order,
            'disclaimer':'Exact issue-field and native-dependency comparison. Frontier uses plan JSON plus issue CLOSED states. Neither issue closure nor metadata equality is product verification.',
            'tickets':report}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', type=Path, required=True)
    parser.add_argument('--github', action='store_true')
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    try:
        report = inspect(args.root.resolve(), args.github)
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
        parser.exit(2, f'audit failed: {error}\n')
    encoded = json.dumps(report, ensure_ascii=False, indent=2) + '\n'
    if args.output:
        try:
            args.output.parent.mkdir(parents=True, exist_ok=True)
            args.output.write_text(encoded)
        except OSError as error:
            parser.exit(2, f'audit output failed: {error}\n')
    for ticket in report['tickets']:
        if ticket['drift']:
            print(ticket['id'], 'DRIFT', '; '.join(ticket['drift']))
    frontier = [t['id'] for t in report['tickets'] if t['state'] == 'OPEN' and t['ready_by_plan_dependencies']]
    print('READY BY PLAN DEPENDENCIES:', ', '.join(frontier) or 'none')
    print('PRODUCT VERIFICATION: NOT PERFORMED')
    if not args.output:
        print(encoded)
    return int(any(t['drift'] for t in report['tickets']))

if __name__ == '__main__':
    raise SystemExit(main())
