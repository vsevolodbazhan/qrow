#!/usr/bin/env python3
"""Deterministic Codex app-server fixture for the native Qrow UI test."""

import json
import os
import sys
import threading
import time

# Like Codex, save a thread only after its first turn. The state directory
# keeps thread IDs unique and saved threads resumable across app restarts.
state_dir = os.path.join(os.environ["QROW_DATA_DIR"], "fake-codex")
os.makedirs(os.path.join(state_dir, "rollouts"), exist_ok=True)
counter_path = os.path.join(state_dir, "thread-counter")
live_threads = set()
# Qrow asks for a conversation title in an ephemeral thread that Codex never saves.
title_threads = set()
# The driver creates this file to start without an account.
signed_out_path = os.path.join(state_dir, "signed-out")
# The driver reads this file to find out when a server process stops.
with open(os.path.join(state_dir, "processes"), "a") as processes:
    processes.write(f"{os.getpid()}\n")


def has_rollout(thread):
    return thread in live_threads or os.path.exists(os.path.join(state_dir, "rollouts", thread))


def save_rollout(thread):
    open(os.path.join(state_dir, "rollouts", thread), "w").close()


def missing_rollout(thread):
    return {"code": -32600, "message": f"no rollout found for thread id {thread}"}


def next_thread_number():
    try:
        with open(counter_path) as counter:
            number = int(counter.read()) + 1
    except FileNotFoundError:
        number = 1
    with open(counter_path, "w") as counter:
        counter.write(str(number))
    return number


def generated_title(prompt):
    # Title the first user message so that the driver can tell which text Qrow sent.
    start = prompt.index('<message role="user">\n') + len('<message role="user">\n')
    words = prompt[start:prompt.index("\n</message>", start)].split()
    return "Title: " + " ".join(words[:3])


thread_id = None
turn_number = 0
pending_edit = None
pending_run = None
pending_message = ""
pending_workspace = None
pending_read_retry = None
unknown_tab_id = "00000000-0000-0000-0000-000000000001"


def wide_table():
    # The rows match a reply that the transcript cut off. The driver's table
    # check depends on these text widths.
    rows = [
        (2866700, "16:09:01", "yandex.org"),
        (2866682, "16:30:38", "sbscr"),
        (2866652, "16:13:34", "yandex.org"),
        (2866964, "16:38:26", "yandex.org"),
        (2866859, "16:06:59", "sbscr"),
        (2866801, "16:55:37", "yandex.org"),
        (2866661, "16:15:20", "google.org"),
        (2866651, "16:11:08", "yandex.org"),
        (2866799, "16:59:18", "yandex.org"),
        (2866762, "16:34:18", "google.org"),
    ]
    table = "".join(f"| {click} | 2010-02-19 {time} | gate | {marker} |\n" for click, time, marker in rows)
    return (
        "Ran a synthetic wide table query: `SELECT * FROM avia.clicks LIMIT 10;` on the Clicks tab. "
        "It returned 10 rows. Here\u2019s a compact preview; `LIMIT 10` does not guarantee row order.\n\n"
        "| click_id | created_at | type | marker |\n| --: | --- | --- | --- |\n" + table
    )


def bold_reply():
    # The first paragraph matches a reply that the transcript cut off at its
    # right edge. Inline code makes Markdown lay out a paragraph as an inline
    # flow. There, every line of the bold paragraph overflows if the line
    # wrapper measures bold text in the regular face.
    sentence = "Bold words wrap inside the transcript so that no letter is hidden at the right edge."
    return (
        "There were **44,266,382 distinct searches** in `avia.searches` for the last seven "
        "complete days, September 20–26, 2026.\n\n"
        f"`pdate` **{' '.join([sentence] * 4)}**"
    )


send_lock = threading.Lock()


def send(message):
    with send_lock:
        print(json.dumps(message, separators=(",", ":")), flush=True)


# Held turns run in their own threads, like turns of several Codex threads.
# Each tool call has a handler for its answer.
call_handlers = {}
answered_calls = set()
next_call_id = [20000]
handlers_lock = threading.Lock()


def call_tool(thread, turn, tool, arguments, handler, replay=False):
    with handlers_lock:
        next_call_id[0] += 1
        call_id = next_call_id[0]
        call_handlers[call_id] = handler
    call = {
        "id": call_id,
        "method": "item/tool/call",
        "params": {
            "threadId": thread,
            "turnId": turn,
            "callId": f"held-{call_id}",
            "tool": tool,
            "arguments": arguments,
        },
    }
    send(call)
    if replay:
        # Codex sends a waiting call again when a client resumes its thread.
        send(call)


def wait_for_marker(name, seconds=60):
    """Waits until the test creates the marker file `name`, or for `seconds`."""
    marker = os.path.join(state_dir, name)
    deadline = time.monotonic() + seconds
    while not os.path.exists(marker) and time.monotonic() < deadline:
        time.sleep(0.05)


def finish_turn(thread, turn, text, marker=None):
    def finish():
        if marker:
            wait_for_marker(marker)
        send({"method": "item/agentMessage/delta", "params": {"threadId": thread, "turnId": turn, "delta": text}})
        send(
            {
                "method": "turn/completed",
                "params": {"threadId": thread, "turn": {"id": turn, "status": "completed", "items": []}},
            }
        )

    threading.Thread(target=finish, daemon=True).start()


def hold_turn(thread, turn, label, tab):
    """Waits for the driver, appends a query to the conversation tab, and asks to run it."""
    wait_for_marker(f"release-{label}")
    sql = {"Alpha": "SELECT 11", "Beta": "SELECT 22"}[label]

    def appended(success, result):
        if not success:
            finish_turn(thread, turn, f"Tool failed: {result}")
            return
        arguments = {
            "version": 1,
            "tab_id": result["tab_id"],
            "connection_id": tab["connection_id"],
        }
        if label == "Beta":
            arguments["editor_revision"] = result["editor_revision"]
        call_tool(thread, turn, "query-run", arguments, ran, replay=True)

    def ran(success, result):
        outcome = "ran" if success else result.get("error", {}).get("code", "failed")
        # The test selects another conversation before the Beta turn ends.
        finish_turn(thread, turn, f"Finished {label}: {outcome}", marker="finish-Beta" if label == "Beta" else None)

    arguments = {
        "version": 1,
        "tab_id": tab["id"],
        "connection_id": tab["connection_id"],
        "editor_revision": tab["editor_revision"],
        "sql": sql,
    }
    call_tool(thread, turn, "tab-append-sql", arguments, appended)


# A saved conversation named synthetic-history-* has six turns in three
# pages, newest first, like the history of a long conversation.
HISTORY_PAGES = {None: (5, "page-2"), "page-2": (3, "page-3"), "page-3": (1, None)}


def history_page(cursor):
    first, next_cursor = HISTORY_PAGES[cursor]
    data = []
    for turn in (first + 1, first):
        turn_id = f"history-turn-{turn}"
        data.append({"turnId": turn_id, "item": {"type": "agentMessage", "text": f"History reply {turn}"}})
        question = {"type": "text", "text": f"History question {turn}"}
        data.append({"turnId": turn_id, "item": {"type": "userMessage", "content": [question]}})
    return {"data": data, "nextCursor": next_cursor}


def sign_in_elsewhere():
    # Like a sign-in in another Codex client after a failed sign-in in Qrow.
    wait_for_marker("sign-in-elsewhere", 30)
    os.remove(signed_out_path)
    send({"method": "account/updated", "params": {"authMode": "chatgpt", "planType": "plus"}})


for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    request_id = request.get("id")
    if method is None and request_id in call_handlers:
        with handlers_lock:
            if request_id in answered_calls:
                # Qrow must answer a replayed call only once.
                open(os.path.join(state_dir, "duplicate-answer"), "w").close()
                continue
            answered_calls.add(request_id)
            handler = call_handlers[request_id]
        result = request["result"]
        handler(result["success"], json.loads(result["contentItems"][0]["text"]))
        continue
    if method == "initialize":
        if os.path.exists(os.path.join(state_dir, "hold-initialize")):
            # Keep the startup controls visible through the UI checks.
            wait_for_marker("initialize-release")
        send({"id": request_id, "result": {}})
    elif method == "account/read":
        signed_out = os.path.exists(signed_out_path)
        send(
            {
                "id": request_id,
                "result": {
                    "account": None if signed_out else {"type": "chatgpt", "planType": "plus"},
                    "requiresOpenaiAuth": True,
                },
            }
        )
    elif method == "account/login/start":
        # A sign-in URL would open the browser, so the sign-in fails before that.
        send({"id": request_id, "error": {"code": -32603, "message": "Login server error: port 1455 is in use"}})
        threading.Thread(target=sign_in_elsewhere, daemon=True).start()
    elif method == "model/list":
        send(
            {
                "id": request_id,
                "result": {
                    "data": [
                        {
                            "id": "synthetic-model",
                            "displayName": "Synthetic Model",
                            "description": "Test model",
                            "isDefault": True,
                            "defaultReasoningEffort": "medium",
                            "supportedReasoningEfforts": [
                                {"reasoningEffort": "medium", "description": "Balanced"}
                            ],
                            "defaultServiceTier": "standard",
                            "serviceTiers": [
                                {
                                    "id": "standard",
                                    "name": "Standard",
                                    "description": "Normal speed",
                                },
                                {
                                    "id": "fast",
                                    "name": "Fast",
                                    "description": "Lower latency",
                                },
                            ],
                        }
                    ],
                    "nextCursor": None,
                },
            }
        )
    elif method == "thread/start" and request["params"].get("ephemeral"):
        title_thread = f"synthetic-title-{len(title_threads) + 1}"
        title_threads.add(title_thread)
        send({"id": request_id, "result": {"thread": {"id": title_thread, "name": None, "updatedAt": 1, "turns": []}}})
    elif method == "turn/start" and request["params"]["threadId"] in title_threads:
        params = request["params"]
        title_turn = f"{params['threadId']}-turn"
        send({"id": request_id, "result": {"turn": {"id": title_turn, "status": "inProgress", "items": []}}})
        prompt = params["input"][0]["text"]
        if "Hold title generation" in prompt:
            open(os.path.join(state_dir, "title-generation-pending"), "w").close()
            wait_for_marker("title-generation-release")
        fail_once = os.path.join(state_dir, "title-failure-once")
        if "Fail title generation" in prompt and not os.path.exists(fail_once):
            open(fail_once, "w").close()
            title_reply = "No title"
        else:
            title_reply = json.dumps({"title": generated_title(prompt)})
        reply = {"type": "agentMessage", "text": title_reply}
        send({"method": "item/completed", "params": {"threadId": params["threadId"], "turnId": title_turn, "item": reply}})
        send(
            {
                "method": "turn/completed",
                "params": {"threadId": params["threadId"], "turn": {"id": title_turn, "status": "completed", "items": []}},
            }
        )
    elif method == "thread/unsubscribe":
        title_threads.discard(request["params"]["threadId"])
        send({"id": request_id, "result": {"status": "unsubscribed"}})
    elif method == "thread/name/set":
        send({"id": request_id, "result": {}})
        send(
            {
                "method": "thread/name/updated",
                "params": {"threadId": request["params"]["threadId"], "threadName": request["params"]["name"]},
            }
        )
    elif method in {"thread/start", "thread/resume", "thread/read"}:
        if method == "thread/start":
            if os.path.exists(os.path.join(state_dir, "hold-create")):
                # Keep a new conversation waiting for the driver.
                open(os.path.join(state_dir, "create-pending"), "w").close()
                release = os.path.join(state_dir, "release-create")
                deadline = time.monotonic() + 60
                while not os.path.exists(release) and time.monotonic() < deadline:
                    time.sleep(0.05)
            thread_id = f"synthetic-thread-{next_thread_number()}"
            live_threads.add(thread_id)
        elif not has_rollout(request["params"]["threadId"]):
            send({"id": request_id, "error": missing_rollout(request["params"]["threadId"])})
            continue
        else:
            thread_id = request["params"]["threadId"]
            live_threads.add(thread_id)
        # The turns of a long conversation come without their items. Qrow
        # reads the items in pages.
        turns = [
            {"id": f"history-turn-{turn}", "status": "completed", "items": [], "itemsView": "notLoaded"}
            for turn in range(1, 7)
        ] if method == "thread/read" and thread_id.startswith("synthetic-history") else []
        send(
            {
                "id": request_id,
                "result": {
                    "thread": {
                        "id": thread_id,
                        "name": None,
                        "updatedAt": 1,
                        "turns": turns,
                    }
                },
            }
        )
        history_notification = os.path.join(state_dir, "notify-idle-history")
        if method == "thread/read" and os.path.exists(history_notification):
            os.remove(history_notification)
            # The UI can observe this notification only after it handles the history response.
            send({"method": "thread/name/updated",
                  "params": {"threadId": thread_id, "threadName": "Idle history loaded"}})
    elif method == "thread/delete":
        # Test deletion of a conversation whose Codex history is missing.
        send({"id": request_id, "error": missing_rollout(request["params"]["threadId"])})
    elif method == "turn/interrupt":
        send({"id": request_id, "result": {}})
    elif method == "thread/items/list":
        thread = request["params"]["threadId"]
        page = history_page(request["params"].get("cursor")) if thread.startswith("synthetic-history") else None
        send({"id": request_id, "result": page or {"data": [], "nextCursor": None}})
    elif method == "turn/steer":
        send({"id": request_id, "result": {"turnId": f"synthetic-turn-{turn_number}"}})
    elif method == "turn/start":
        params = request["params"]
        if params["threadId"] not in live_threads:
            send({"id": request_id, "error": missing_rollout(params["threadId"])})
            continue
        thread_id = params["threadId"]
        save_rollout(thread_id)
        turn_number += 1
        turn_id = f"synthetic-turn-{turn_number}"
        message = params["input"][0]["text"]
        if message.startswith("Reject this message"):
            # Qrow puts a message that Codex rejects back in the message field.
            send({"id": request_id, "error": {"code": -32600, "message": "Synthetic rejection"}})
            continue
        pending_message = message
        send(
            {
                "id": request_id,
                "result": {
                    "turn": {"id": turn_id, "status": "inProgress", "items": []}
                },
            }
        )
        if message.startswith("Hold parallel "):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            label = message.split()[2]
            threading.Thread(
                target=hold_turn, args=(thread_id, turn_id, label, context["selected_tab"]), daemon=True
            ).start()
            continue
        if message.startswith("Append and run SQL without revision"):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]

            def ran_append_query(success, result):
                finish_turn(thread_id, turn_id, "I ran the appended query." if success else f"Tool failed: {result}")

            def appended_for_run(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Tool failed: {result}")
                    return
                call_tool(thread_id, turn_id, "query-run", {
                    "version": 1,
                    "tab_id": result["tab_id"],
                    "connection_id": tab["connection_id"],
                }, ran_append_query)

            call_tool(thread_id, turn_id, "tab-append-sql", {
                "version": 1,
                "tab_id": tab["id"],
                "connection_id": tab["connection_id"],
                "editor_revision": tab["editor_revision"],
                "sql": "-- Assistant value\nSELECT 3 AS assistant_value",
            }, appended_for_run)
            continue
        if message.startswith("Report fork context"):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            prefix = context.get("prior_conversation_prefix")
            if prefix:
                finish_turn(thread_id, turn_id, f"Fork prefix received: {len(prefix)} bytes")
            else:
                finish_turn(thread_id, turn_id, "No fork prefix")
            continue
        if message.startswith("Report mentioned items"):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            mentioned = context.get("mentioned_items") or {}
            tab_titles = [t.get("title", "") for t in mentioned.get("tabs", [])]
            tab_sqls = [t.get("sql", "") for t in mentioned.get("tabs", [])]
            table_names = [
                f"{t.get('schema', '')}.{t.get('relation', '')}"
                for t in mentioned.get("tables", [])
            ]
            finish_turn(
                thread_id,
                turn_id,
                f"Mentioned tabs={tab_titles} sql={tab_sqls} tables={table_names}",
            )
            continue
        if message.startswith("Fail once then succeed"):
            fail_marker = os.path.join(state_dir, "fail-once-done")
            if not os.path.exists(fail_marker):
                open(fail_marker, "w").close()
                send({
                    "method": "turn/completed",
                    "params": {
                        "threadId": thread_id,
                        "turn": {
                            "id": turn_id,
                            "status": "failed",
                            "error": {"message": "Transient test error"},
                            "items": [],
                        },
                    },
                })
                continue
            finish_turn(thread_id, turn_id, "Recovered on retry")
            continue
        if message.startswith("Explore and edit SQL"):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]

            def after_append(success, result):
                finish_turn(
                    thread_id,
                    turn_id,
                    "Explored and appended" if success else f"Append failed: {result}",
                )

            def after_read_sql(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Read SQL failed: {result}")
                    return
                call_tool(thread_id, turn_id, "tab-append-sql", {
                    "version": 1,
                    "tab_id": tab["id"],
                    "connection_id": tab["connection_id"],
                    "editor_revision": result["editor_revision"],
                    "sql": "-- Explored query\nSELECT 42 AS answer",
                }, after_append)

            def after_workspace(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Workspace failed: {result}")
                    return
                call_tool(thread_id, turn_id, "tab-read-sql", {
                    "version": 1,
                    "tab_id": tab["id"],
                    "offset": 0,
                }, after_read_sql)

            call_tool(thread_id, turn_id, "workspace-read-context", {"version": 1}, after_workspace)
            continue
        if message.startswith("Title before first reply"):
            open(os.path.join(state_dir, "first-reply-pending"), "w").close()

            def release_first_reply():
                wait_for_marker("first-reply-release")
                finish_turn(thread_id, turn_id, "I can help with this query.")

            threading.Thread(target=release_first_reply, daemon=True).start()
            continue
        if message.startswith("Return to the latest message"):
            # Keep the turn open until the test observed the working indicator.
            wait_for_marker("latest-release")
        if message.startswith("Disconnect Codex"):
            # Stop during the turn, like a Codex crash.
            sys.exit(0)
        if message.startswith("Write query with another tab ID"):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]
            other = next(item for item in context["tabs"] if item["id"] != tab["id"])
            wait_for_marker("wrong-tab-ready", 15)
            pending_edit = turn_id
            send(
                {
                    "id": 9000 + turn_number,
                    "method": "item/tool/call",
                    "params": {
                        "threadId": thread_id,
                        "turnId": turn_id,
                        "callId": f"edit-{turn_number}",
                        "tool": "tab-append-sql",
                        "arguments": {
                            "version": 1,
                            "tab_id": other["id"],
                            "connection_id": other["connection_id"],
                            "editor_revision": tab["editor_revision"],
                            "sql": "-- Tables in dwh_meta\nSHOW TABLES IN dwh_meta",
                        },
                    },
                }
            )
        elif message.startswith(("Write SELECT 1", "Write SELECT 2", "Write a long query")):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]
            pending_edit = turn_id
            if message.startswith("Write a long query"):
                # Qrow formats a long query in its own layout, also when the
                # model wrote it on several lines. The comment stays as written.
                query = (
                    "-- Bookings by state\n"
                    "SELECT state, COUNT(*) AS bookings, MAX(booked_at) AS last_booked_at\n"
                    "FROM integrations.bookings GROUP BY state;"
                )
            else:
                query = "SELECT 1" if message.startswith("Write SELECT 1") else "SELECT 2"
            send(
                {
                    "id": 9000 + turn_number,
                    "method": "item/tool/call",
                    "params": {
                        "threadId": thread_id,
                        "turnId": turn_id,
                        "callId": f"edit-{turn_number}",
                        "tool": "tab-append-sql",
                        "arguments": {
                            "version": 1,
                            "tab_id": tab["id"],
                            "connection_id": tab["connection_id"],
                            "editor_revision": tab["editor_revision"],
                            "sql": query,
                        },
                    },
                }
            )
        elif message.startswith("Append two SQL statements with edit tool"):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]
            pending_edit = turn_id
            end = len(tab["sql"].encode("utf-8"))
            send(
                {
                    "id": 9000 + turn_number,
                    "method": "item/tool/call",
                    "params": {
                        "threadId": thread_id,
                        "turnId": turn_id,
                        "callId": f"edit-{turn_number}",
                        "tool": "tab-edit-sql",
                        "arguments": {
                            "version": 1,
                            "tab_id": tab["id"],
                            "connection_id": tab["connection_id"],
                            "editor_revision": tab["editor_revision"],
                            "edits": [{
                                "start": end,
                                "end": end,
                                "replacement": "\n\nSELECT 1;\n\nSELECT 2",
                            }],
                        },
                    },
                }
            )
        elif message.startswith("Append then retarget and run without revision"):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]

            def rejected_implicit_run(success, result):
                code = result.get("error", {}).get("code")
                finish_turn(thread_id, turn_id, f"Implicit run rejected: {code}" if not success else "Implicit run unexpectedly accepted")

            def retargeted_run(success, result):
                if success or result.get("error", {}).get("code") != "approval_cancelled":
                    finish_turn(thread_id, turn_id, f"Retarget failed: {result}")
                    return
                call_tool(thread_id, turn_id, "query-run", {
                    "version": 1,
                    "tab_id": tab["id"],
                    "connection_id": tab["connection_id"],
                }, rejected_implicit_run)

            def appended_before_retarget(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Append failed: {result}")
                    return
                call_tool(thread_id, turn_id, "query-run", {
                    "version": 1,
                    "tab_id": tab["id"],
                    "connection_id": tab["connection_id"],
                    "editor_revision": result["editor_revision"],
                    "statement_range": tab["statement_ranges"][0],
                }, retargeted_run)

            call_tool(thread_id, turn_id, "tab-append-sql", {
                "version": 1,
                "tab_id": tab["id"],
                "connection_id": tab["connection_id"],
                "editor_revision": tab["editor_revision"],
                "sql": "-- Third statement\nSELECT 3",
            }, appended_before_retarget)
        elif message.startswith("Edit the selected statement and run it"):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]
            selected = tab["selected_range"]

            def ran_edited(success, result):
                code = result.get("error", {}).get("code")
                finish_turn(thread_id, turn_id, "Edited run asked for approval" if code == "approval_cancelled" else f"Edited run failed: {result}")

            def edited(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Edit failed: {result}")
                    return
                # Models usually send the range of the statement they changed.
                call_tool(thread_id, turn_id, "query-run", {
                    "version": 1,
                    "tab_id": tab["id"],
                    "connection_id": tab["connection_id"],
                    "editor_revision": result["editor_revision"],
                    "statement_range": result["selected_range"],
                }, ran_edited)

            call_tool(thread_id, turn_id, "tab-edit-sql", {
                "version": 1,
                "tab_id": tab["id"],
                "connection_id": tab["connection_id"],
                "editor_revision": tab["editor_revision"],
                "edits": [{
                    "start": selected["start"],
                    "end": selected["end"],
                    "replacement": "SELECT 10;",
                }],
            }, edited)
        elif message.startswith("Rewrite the last statement with edit tool"):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]
            pending_edit = turn_id
            # The driver seeds lowercase keywords and a tab size of 4.
            rewrite_style = context["sql_style"]
            last = tab["statement_ranges"][-1]
            send(
                {
                    "id": 9000 + turn_number,
                    "method": "item/tool/call",
                    "params": {
                        "threadId": thread_id,
                        "turnId": turn_id,
                        "callId": f"edit-{turn_number}",
                        "tool": "tab-edit-sql",
                        "arguments": {
                            "version": 1,
                            "tab_id": tab["id"],
                            "connection_id": tab["connection_id"],
                            "editor_revision": tab["editor_revision"],
                            "edits": [{
                                "start": last["start"],
                                "end": last["end"],
                                # Models often write a query on one line. Qrow formats it.
                                "replacement": (
                                    "SELECT state, COUNT(*) AS bookings, MAX(booked_at) AS "
                                    "last_booked_at FROM integrations.bookings GROUP BY state"
                                ),
                            }],
                        },
                    },
                }
            )
        elif message.startswith("Run tab selected after rename"):
            wait_for_marker("retarget-ready", 15)
            pending_read_retry = turn_id
            send(
                {
                    "id": 9000 + turn_number,
                    "method": "item/tool/call",
                    "params": {
                        "threadId": thread_id,
                        "turnId": turn_id,
                        "callId": f"read-{turn_number}",
                        "tool": "tab-read-sql",
                        "arguments": {"version": 1, "tab_id": unknown_tab_id},
                    },
                }
            )
        elif message.startswith("Read the tab SQL in pages"):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]
            pages = []

            def read_sql(offset):
                def received(success, result):
                    if not success:
                        finish_turn(thread_id, turn_id, f"Tool failed: {result}")
                        return
                    pages.append(result["sql"])
                    if result["next_offset"] is not None:
                        read_sql(result["next_offset"])
                    else:
                        total = len("".join(pages).encode())
                        finish_turn(
                            thread_id,
                            turn_id,
                            f"Read {total} of {result['sql_bytes']} bytes in {len(pages)} pages.",
                        )

                call_tool(thread_id, turn_id, "tab-read-sql", {"version": 1, "tab_id": tab["id"], "offset": offset}, received)

            read_sql(0)
        elif message == "List live schemas":
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            connection = context["selected_tab"]["connection_id"]

            def listed(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Tool failed: {result}")
                    return
                names = ",".join(schema["name"] for schema in result["schemas"])
                finish_turn(thread_id, turn_id, f"Live schemas: {names}")

            call_tool(thread_id, turn_id, "catalog-list-schemas", {
                "version": 1, "connection_id": connection,
            }, listed)
        elif message.startswith("Describe the live table "):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            target, _, connection_name = message.removeprefix("Describe the live table ").partition(" on ")
            schema, relation = target.split(".")
            connection = context["selected_tab"]["connection_id"]
            if connection_name:
                connection = next(c["id"] for c in context["connections"] if c["name"] == connection_name)

            def described(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Tool failed: {result}")
                    return
                columns = ",".join(f"{c['name']} {c['data_type']}" for c in result["columns"])
                finish_turn(thread_id, turn_id, f"Live columns: {columns}")

            call_tool(thread_id, turn_id, "catalog-describe-relation", {
                "version": 1, "connection_id": connection,
                "schema": schema, "relation": relation,
            }, described)
        elif message.startswith("Report notes"):
            # The reply names the message, so that each reply is unique.
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            notes = json.dumps(context.get("connection_notes"))
            unchanged = context.get("connection_notes_unchanged", False)
            finish_turn(thread_id, turn_id, f"{message}: notes {notes}, unchanged {unchanged}")
        elif message.startswith("Read workspace notes"):
            def read_notes(success, result):
                notes = json.dumps(result.get("connection_notes")) if success else f"failed {result}"
                finish_turn(thread_id, turn_id, f"{message}: notes {notes}")

            call_tool(thread_id, turn_id, "workspace-read-context", {"version": 1}, read_notes)
        elif message.startswith("Read dbt"):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            dbt = context.get("dbt") or {}
            referenced = dbt.get("referenced_models", [])
            found = {}

            def failed(result):
                return result.get("error", {}).get("code", "failed")

            def read_sql(success, result):
                sql = (
                    f"{result['code']} sql, compiled missing {result['compiled_missing']}"
                    if success else failed(result)
                )
                finish_turn(
                    thread_id,
                    turn_id,
                    f"dbt {dbt.get('dbt_version')}, models {dbt.get('models')}; "
                    f"model {referenced[0]['unique_id']}, table points to {found['pointer']}; "
                    f"{found['described']}; parents {found['lineage']}; {sql}",
                )

            def traced(success, result):
                found["lineage"] = result["resource_count"] if success else failed(result)
                call_tool(thread_id, turn_id, "dbt-read-sql", {
                    "version": 1, "connection_id": dbt["connection_id"],
                    "model": referenced[0]["unique_id"],
                }, read_sql)

            def described(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Tool failed: {result}")
                    return
                columns = ",".join(f"{c['name']} {len(c['tests'])} tests" for c in result["columns"])
                found["described"] = (
                    f"{result['materialized']}, {result['test_count']} tests, columns {columns}"
                )
                call_tool(thread_id, turn_id, "dbt-read-lineage", {
                    "version": 1, "connection_id": dbt["connection_id"],
                    "model": referenced[0]["unique_id"], "direction": "upstream",
                }, traced)

            def pointed(success, result):
                found["pointer"] = result.get("dbt_model") if success else failed(result)
                call_tool(thread_id, turn_id, "dbt-describe-model", {
                    "version": 1, "connection_id": dbt["connection_id"],
                    "model": referenced[0]["relation"], "columns": ["id"],
                }, described)

            if not referenced:
                finish_turn(thread_id, turn_id, f"No dbt models: {json.dumps(dbt)[:2000]}")
            else:
                schema, relation = referenced[0]["relation"].split(".")
                call_tool(thread_id, turn_id, "catalog-describe-relation", {
                    "version": 1, "connection_id": dbt["connection_id"],
                    "schema": schema, "relation": relation,
                }, pointed)
        elif message.startswith("Read the catalog"):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            catalog = context.get("catalog") or {}
            connection = catalog.get("connection_id")
            referenced = ",".join(r["relation"] for r in catalog.get("referenced_relations", []))
            found = {}

            def failed(result):
                return result.get("error", {}).get("code", "failed")

            def described_missing(success, result):
                missing = "ok" if success else failed(result)
                finish_turn(
                    thread_id,
                    turn_id,
                    f"Catalog: loaded {catalog.get('loaded')}, referenced {referenced}; "
                    f"schemas {found['schemas']}; relations {found['relations']}; "
                    f"columns {found['columns']}; daily {missing}",
                )

            def described(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Tool failed: {result}")
                    return
                found["columns"] = ",".join(f"{c['name']} {c['data_type']}" for c in result["columns"])
                call_tool(thread_id, turn_id, "catalog-describe-relation", {
                    "version": 1, "connection_id": connection, "schema": "avia", "relation": "daily",
                }, described_missing)

            def listed_relations(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Tool failed: {result}")
                    return
                found["relations"] = ",".join(r["name"] for r in result["relations"])
                call_tool(thread_id, turn_id, "catalog-describe-relation", {
                    "version": 1, "connection_id": connection, "schema": "avia", "relation": "bookings",
                }, described)

            def listed_schemas(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Tool failed: {result}")
                    return
                found["schemas"] = ",".join(s["name"] for s in result["schemas"])
                call_tool(thread_id, turn_id, "catalog-list-relations", {
                    "version": 1, "connection_id": connection, "schema": "avia", "pattern": "b*",
                }, listed_relations)

            call_tool(thread_id, turn_id, "catalog-list-schemas", {"version": 1, "connection_id": connection}, listed_schemas)
        elif message == "Search the catalog":
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            connection = context["selected_tab"]["connection_id"]
            found = {}

            def empty_search(success, result):
                code = result.get("error", {}).get("code", "ok") if not success else "ok"
                finish_turn(
                    thread_id,
                    turn_id,
                    f"relations {found['relations']}; columns {found['columns']}; empty {code}",
                )

            def searched_columns(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Tool failed: {result}")
                    return
                found["columns"] = ",".join(
                    f"{m['schema']}.{m['relation']}:{','.join(c['name'] for c in m.get('matched_columns', []))}"
                    for m in result["matches"]
                )
                call_tool(thread_id, turn_id, "catalog-search", {
                    "version": 1, "connection_id": connection,
                }, empty_search)

            def searched_relations(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Tool failed: {result}")
                    return
                found["relations"] = ",".join(
                    f"{m['schema']}.{m['relation']}" for m in result["matches"]
                )
                call_tool(thread_id, turn_id, "catalog-search", {
                    "version": 1, "connection_id": connection, "column_pattern": "*gate*",
                }, searched_columns)

            call_tool(thread_id, turn_id, "catalog-search", {
                "version": 1, "connection_id": connection, "relation_pattern": "*book*",
            }, searched_relations)
        elif message == "Pin current results as Baseline":
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]

            def pinned(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Pin failed: {result}")
                    return
                finish_turn(
                    thread_id,
                    turn_id,
                    f"Pinned id={result['result_id']} title={result['title']} rows={result['downloaded_rows']}",
                )

            call_tool(thread_id, turn_id, "query-pin-results", {
                "version": 1, "tab_id": tab["id"], "title": "Baseline",
            }, pinned)
        elif message == "Compare pinned Baseline with live results":
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]
            pinned_list = tab.get("pinned_results", [])
            baseline = next((r for r in pinned_list if r["title"] == "Baseline"), None)
            if baseline is None:
                finish_turn(thread_id, turn_id, f"Missing Baseline in context: {pinned_list}")
            else:
                read = {}

                def read_live(success, result):
                    if not success:
                        finish_turn(thread_id, turn_id, f"Live read failed: {result}")
                        return
                    read["live"] = result["rows"]
                    finish_turn(
                        thread_id,
                        turn_id,
                        f"Baseline={read['baseline']} Live={read['live']} pinned_count={len(pinned_list)}",
                    )

                def read_baseline(success, result):
                    if not success:
                        finish_turn(thread_id, turn_id, f"Pinned read failed: {result}")
                        return
                    assert result["result_id"] == baseline["id"]
                    assert result["title"] == "Baseline"
                    assert result["pinned"] is True
                    read["baseline"] = result["rows"]
                    call_tool(thread_id, turn_id, "query-read-results", {
                        "version": 1, "tab_id": tab["id"], "offset": 0, "count": 10,
                    }, read_live)

                call_tool(thread_id, turn_id, "query-read-results", {
                    "version": 1, "tab_id": tab["id"], "result_id": baseline["id"], "offset": 0, "count": 10,
                }, read_baseline)
        elif message == "Pin duplicate title":
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]

            def pinned(success, result):
                code = result.get("error", {}).get("code", "ok") if not success else "ok"
                finish_turn(thread_id, turn_id, f"Duplicate pin: {code}")

            call_tool(thread_id, turn_id, "query-pin-results", {
                "version": 1, "tab_id": tab["id"], "title": "Baseline",
            }, pinned)
        elif message.startswith("Pin live result as "):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]
            title = message.removeprefix("Pin live result as ")

            def pinned(success, result):
                if not success:
                    code = result.get("error", {}).get("code", "failed")
                    finish_turn(thread_id, turn_id, f"Pin {title}: {code}")
                    return
                finish_turn(
                    thread_id,
                    turn_id,
                    f"Pin {title}: ok id={result['result_id']} title={result['title']}",
                )

            call_tool(thread_id, turn_id, "query-pin-results", {
                "version": 1, "tab_id": tab["id"], "title": title,
            }, pinned)
        elif message.startswith("Rename pinned result "):
            # Format: "Rename pinned result <id> to <title>"
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]
            rest = message.removeprefix("Rename pinned result ")
            result_id_str, title = rest.split(" to ", 1)

            def pinned(success, result):
                if not success:
                    code = result.get("error", {}).get("code", "failed")
                    finish_turn(thread_id, turn_id, f"Rename {result_id_str}: {code}")
                    return
                finish_turn(
                    thread_id,
                    turn_id,
                    f"Rename {result_id_str}: ok title={result['title']}",
                )

            call_tool(thread_id, turn_id, "query-pin-results", {
                "version": 1,
                "tab_id": tab["id"],
                "result_id": int(result_id_str),
                "title": title,
            }, pinned)
        elif message == "Check pinned status and error paths":
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]
            other_tab_id = "00000000-0000-0000-0000-000000000099"
            checks = {}

            def checked_wrong_tab_pin(success, result):
                checks["wrong_tab_pin"] = result.get("error", {}).get("code", "ok") if not success else "ok"
                finish_turn(
                    thread_id,
                    turn_id,
                    (
                        f"status_pinned={checks['status_pinned']} "
                        f"missing_result={checks['missing_result']} "
                        f"wrong_tab_read={checks['wrong_tab_read']} "
                        f"empty_title={checks['empty_title']} "
                        f"long_title={checks['long_title']} "
                        f"wrong_tab_pin={checks['wrong_tab_pin']}"
                    ),
                )

            def checked_long_title(success, result):
                checks["long_title"] = result.get("error", {}).get("code", "ok") if not success else "ok"
                call_tool(thread_id, turn_id, "query-pin-results", {
                    "version": 1, "tab_id": other_tab_id, "result_id": 1, "title": "Other",
                }, checked_wrong_tab_pin)

            def checked_empty_title(success, result):
                checks["empty_title"] = result.get("error", {}).get("code", "ok") if not success else "ok"
                call_tool(thread_id, turn_id, "query-pin-results", {
                    "version": 1, "tab_id": tab["id"], "title": "x" * 61,
                }, checked_long_title)

            def checked_wrong_tab_read(success, result):
                checks["wrong_tab_read"] = result.get("error", {}).get("code", "ok") if not success else "ok"
                call_tool(thread_id, turn_id, "query-pin-results", {
                    "version": 1, "tab_id": tab["id"], "title": "   ",
                }, checked_empty_title)

            def checked_missing_result(success, result):
                checks["missing_result"] = result.get("error", {}).get("code", "ok") if not success else "ok"
                call_tool(thread_id, turn_id, "query-read-results", {
                    "version": 1, "tab_id": other_tab_id, "result_id": 1, "offset": 0, "count": 5,
                }, checked_wrong_tab_read)

            def checked_status(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Status failed: {result}")
                    return
                checks["status_pinned"] = ",".join(r["title"] for r in result.get("pinned_results", []))
                call_tool(thread_id, turn_id, "query-read-results", {
                    "version": 1, "tab_id": tab["id"], "result_id": 999, "offset": 0, "count": 5,
                }, checked_missing_result)

            call_tool(thread_id, turn_id, "query-read-status", {
                "version": 1, "tab_id": tab["id"],
            }, checked_status)
        elif message.startswith("Read the latest execution logs"):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])

            def received(success, result):
                if not success:
                    finish_turn(thread_id, turn_id, f"Tool failed: {result}")
                    return
                text = result["text"]
                finish_turn(
                    thread_id,
                    turn_id,
                    f"Logs: query {'logged-query' in text}, rejected SQL {'one statement' in text}",
                )

            call_tool(thread_id, turn_id, "query-read-logs", {
                "version": 1, "tab_id": context["selected_tab"]["id"], "scope": "latest_execution",
            }, received)
        elif message.startswith("Run 170 rows and read results"):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]
            read_ids = set()
            omitted = []

            def read_page(offset):
                def received(success, result):
                    if not success:
                        finish_turn(thread_id, turn_id, f"Tool failed: {result}")
                        return
                    next_offset = result["next_offset"]
                    if next_offset <= offset:
                        finish_turn(thread_id, turn_id, f"Read results stalled at {offset}")
                        return
                    read_ids.update(int(row[0]) for row in result["rows"])
                    omitted.extend(result.get("omitted_row_offsets", []))
                    if result["more_downloaded_rows"]:
                        read_page(next_offset)
                    elif next_offset == 170 and read_ids == set(range(170)) - {25} and omitted == [25]:
                        finish_turn(thread_id, turn_id, "Read all 170 row positions.")
                    else:
                        finish_turn(thread_id, turn_id, f"Bad result paging: {next_offset}, {len(read_ids)}, {omitted}")

                call_tool(thread_id, turn_id, "query-read-results", {
                    "version": 1, "tab_id": tab["id"], "offset": offset, "count": 100,
                }, received)

            def ran(success, result):
                if not success or result.get("downloaded_rows") != 170:
                    finish_turn(thread_id, turn_id, f"Tool failed: {result}")
                    return
                read_ids.update(int(row[0]) for row in result["rows"])
                omitted.extend(result.get("omitted_row_offsets", []))
                read_page(result["next_offset"])

            call_tool(thread_id, turn_id, "query-run", {
                "version": 1, "tab_id": tab["id"],
                "connection_id": tab["connection_id"],
                "editor_revision": tab["editor_revision"],
            }, ran)
        elif message.startswith(("Run selected SQL", "Run first SQL by range")):
            context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
            tab = context["selected_tab"]
            if message.startswith("Run first SQL by range"):
                assert tab["statement_ranges"] == [
                    {"start": 0, "end": 9},
                    {"start": 11, "end": 20},
                    {"start": 22, "end": 30},
                ]
                assert tab["statement_ranges_truncated"] is False
            pending_run = turn_id
            send(
                {
                    "id": 9000 + turn_number,
                    "method": "item/tool/call",
                    "params": {
                        "threadId": thread_id,
                        "turnId": turn_id,
                        "callId": f"run-{turn_number}",
                        "tool": "query-run",
                        "arguments": {
                            "version": 1,
                            "tab_id": tab["id"],
                            "connection_id": tab["connection_id"],
                            "editor_revision": tab["editor_revision"],
                            **({"statement_range": tab["statement_ranges"][0]}
                               if message.startswith("Run first SQL by range") else {}),
                        },
                    },
                }
            )
        elif message.startswith("Hold a buffered reply"):
            def buffered_reply(thread=thread_id, turn=turn_id, message=message):
                first = "**Buffered reply**"
                send({"method": "item/agentMessage/delta",
                      "params": {"threadId": thread, "turnId": turn, "delta": first}})
                open(os.path.join(state_dir, "buffered-partial"), "w").close()
                wait_for_marker("buffered-release")
                if message.endswith("disconnect"):
                    os._exit(0)
                if message.endswith("failure"):
                    send({"method": "turn/completed", "params": {
                        "threadId": thread, "turn": {"id": turn, "status": "failed",
                        "error": {"message": "Synthetic buffered failure"}, "items": []}}})
                    return
                rest = "\n\n| Column | Value |\n| --- | --- |\n| Result | 1 |"
                if message.endswith("long"):
                    rest = "\n\n" + "word " * 2000 + rest
                send({"method": "item/agentMessage/delta",
                      "params": {"threadId": thread, "turnId": turn, "delta": rest}})
                send({"method": "item/completed", "params": {"threadId": thread, "turnId": turn,
                      "item": {"type": "agentMessage", "text": first + rest}}})
                open(os.path.join(state_dir, "buffered-complete"), "w").close()
                if message.endswith("twice"):
                    wait_for_marker("buffered-second-start")
                    send({"method": "item/agentMessage/delta", "params": {
                        "threadId": thread, "turnId": turn, "delta": "Second buffered"}})
                    open(os.path.join(state_dir, "buffered-second-partial"), "w").close()
                    wait_for_marker("buffered-second-release")
                    send({"method": "item/agentMessage/delta", "params": {
                        "threadId": thread, "turnId": turn, "delta": " reply."}})
                    send({"method": "item/completed", "params": {"threadId": thread,
                          "turnId": turn, "item": {"type": "agentMessage", "text": "Second buffered reply."}}})
                wait_for_marker("buffered-turn-release")
                send({"method": "turn/completed", "params": {
                    "threadId": thread, "turn": {"id": turn, "status": "completed", "items": []}}})

            threading.Thread(target=buffered_reply, daemon=True).start()
        elif message.startswith("Stream a reply in bursts"):
            # Three parts of 20 words with pauses, like a model that sends a
            # reply in large parts at irregular times.
            def send_bursts(thread=thread_id, turn=turn_id, message=message):
                for burst in range(3):
                    if burst:
                        time.sleep(0.3)
                    delta = "".join(f"burst{burst}word{index} " for index in range(20))
                    send({"method": "item/agentMessage/delta",
                          "params": {"threadId": thread, "turnId": turn, "delta": delta}})
                finish_turn(thread, turn, f"End of {message}")

            threading.Thread(target=send_bursts, daemon=True).start()
        elif message.startswith("Stream a large reply"):
            # About 400 KB in 400 deltas of 1 KB, like a long generated
            # script. Each delta has one paragraph.
            for number in range(400):
                delta = f"part{number:03} " + "synthetic text " * 67 + "\n\n"
                send({"method": "item/agentMessage/delta",
                      "params": {"threadId": thread_id, "turnId": turn_id, "delta": delta}})
            finish_turn(thread_id, turn_id, f"End of {message}")
        elif message.startswith("Stream a long reply"):
            # About 16 KB in 800 deltas, like a long streamed answer. Qrow
            # buffers at most 1,024 events and drops the deltas after that.
            for number in range(800):
                delta = f"word{number} synthetic text " + ("\n\n" if number % 40 == 39 else "")
                send({"method": "item/agentMessage/delta",
                      "params": {"threadId": thread_id, "turnId": turn_id, "delta": delta}})
            finish_turn(thread_id, turn_id, f"End of {message}")
        else:
            if message.startswith(("Report the SQL style", "Report the tab SQL")):
                context = json.loads(params["additionalContext"]["qrow_workspace"]["value"])
                style = context["sql_style"]
                tab = context["selected_tab"]
            answer = (
                f"SQL window: offset {tab['sql_offset']}, {len(tab['sql'].encode())} of "
                f"{tab['sql_bytes']} bytes, truncated {tab['sql_truncated']}"
                if message.startswith("Report the tab SQL window")
                else 
                f"SQL style: {style['keyword_case']}, {style['indent_spaces']} spaces"
                if message.startswith("Report the SQL style")
                else f"Tab SQL: {context['selected_tab']['sql']}"
                if message.startswith("Report the tab SQL")
                # A suffix after the request names the reply in its lines.
                else "\n\n".join(f"Line {number}: synthetic assistant text{message[15:]}" for number in range(1, 41))
                if message.startswith("Show many lines")
                else (
                    "Here are two examples.\n\n```sql\n-- Пример\nSELECT '你好',\n    42;\n```\n\n"
                    "~~~\n  second block\n\nlast line\n~~~"
                )
                if message.startswith("Show copyable code blocks")
                else wide_table()
                if message.startswith("Show a wide table")
                else bold_reply()
                if message.startswith("Show a bold reply")
                else (
                    "**I can help with this query.**\n\n"
                    "Use `SELECT 1` to check the selected tab.\n\n"
                    "| Column | Value |\n| --- | --- |\n| Result | 1 |"
                )
            )
            if message.startswith("Show leading whitespace reply"):
                answer = "\n\n" + answer
            send(
                {
                    "method": "item/agentMessage/delta",
                    "params": {
                        "threadId": thread_id,
                        "turnId": turn_id,
                        "delta": answer,
                    },
                }
            )
            send(
                {
                    "method": "turn/completed",
                    "params": {
                        "threadId": thread_id,
                        "turn": {"id": turn_id, "status": "completed", "items": []},
                    },
                }
            )
    elif (
        request_id is not None
        and (pending_edit or pending_run or pending_workspace or pending_read_retry)
        and request_id == 9000 + turn_number
    ):
        turn_id = pending_edit or pending_run or pending_workspace or pending_read_retry
        text = request["result"]["contentItems"][0]["text"]
        result = json.loads(text)
        if pending_read_retry:
            pending_read_retry = None
            # An unknown tab ID reads the conversation tab, not the tab that the
            # user selected during the turn.
            assert request["result"]["success"] and result["sql"] == "SELECT 1;"
            pending_workspace = turn_id
            send(
                {
                    "id": 9000 + turn_number,
                    "method": "item/tool/call",
                    "params": {
                        "threadId": thread_id,
                        "turnId": turn_id,
                        "callId": f"workspace-{turn_number}",
                        "tool": "workspace-read-context",
                        "arguments": {"version": 1},
                    },
                }
            )
            continue
        if pending_workspace:
            pending_workspace = None
            if request["result"]["success"]:
                tab = result["selected_tab"]
                pending_run = turn_id
                send(
                    {
                        "id": 9000 + turn_number,
                        "method": "item/tool/call",
                        "params": {
                            "threadId": thread_id,
                            "turnId": turn_id,
                            "callId": f"run-{turn_number}",
                            "tool": "query-run",
                            "arguments": {
                                "version": 1,
                                "tab_id": unknown_tab_id,
                                "connection_id": tab["connection_id"],
                                "editor_revision": tab["editor_revision"],
                            },
                        },
                    }
                )
                continue
        if not request["result"]["success"]:
            message = f"Tool failed: {result}"
        elif pending_run:
            # A finished query returns its first rows, so the model needs no query-read-results call.
            expected = {"with approval": [["1"]], "automatically": [["2"]]}
            rows = next((rows for key, rows in expected.items() if key in pending_message), None)
            if "next_offset" not in result or (rows is not None and result.get("rows") != rows):
                message = f"Tool failed: the query result has no expected rows: {result}"
            else:
                message = "I ran the query."
        elif pending_message.startswith("Append two SQL statements with edit tool"):
            message = (
                "I updated the SQL."
                if result.get("selected_range") == {"start": 22, "end": 30}
                else f"Tool failed: the edited statement was not selected: {result}"
            )
        elif pending_message.startswith("Rewrite the last statement with edit tool"):
            expected_style = {"keyword_case": "lowercase", "indent_spaces": 4}
            message = (
                f"Tool failed: the context has SQL style {rewrite_style}"
                if rewrite_style != expected_style
                else "I formatted the SQL."
                if result.get("formatted") is True
                else f"Tool failed: the rewritten query was not formatted: {result}"
            )
        elif pending_message.startswith("Write a long query"):
            # The selected range covers the formatted statement, not its comment.
            statement = (
                "SELECT\n  state,\n  COUNT(*) AS bookings,\n  MAX(booked_at) AS last_booked_at\n"
                "FROM integrations.bookings\nGROUP BY state;"
            )
            sql_bytes = result.get("sql_bytes", 0)
            message = (
                "I formatted the SQL."
                if result.get("formatted") is True
                and result.get("statement_range")
                == {"start": sql_bytes - len(statement), "end": sql_bytes}
                else f"Tool failed: the long query was not formatted or selected: {result}"
            )
        elif result.get("statement_range") is not None:
            message = "I updated the SQL."
        else:
            message = f"Tool failed: the edit result has no range: {result}"
        send(
            {
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": thread_id,
                    "turnId": turn_id,
                    "delta": message,
                },
            }
        )
        send(
            {
                "method": "turn/completed",
                "params": {
                    "threadId": thread_id,
                    "turn": {"id": turn_id, "status": "completed", "items": []},
                },
            }
        )
        pending_edit = None
        pending_run = None
