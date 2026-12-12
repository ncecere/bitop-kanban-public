// Bitop Kanban: what the page does in the browser beyond what the server renders.
//
// The server re-renders the page live, so nothing here keeps references to elements.
// Every handler is attached once to the window and looks elements up when it fires.

(() => {
    "use strict";

    const $ = (selector, root = document) => root.querySelector(selector);
    const click = (selector) => $(selector)?.click();
    const isTyping = (target) =>
        target instanceof HTMLElement &&
        (target.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(target.tagName));

    // ----- Dragging cards between and within lanes -------------------------------------

    const DRAG_THRESHOLD = 5;
    let drag = null; // { card, startX, startY, offsetX, offsetY, ghost, line, lane, before, active }
    let suppressClick = false;

    function startDrag(event) {
        const rect = drag.card.getBoundingClientRect();
        drag.active = true;
        drag.offsetX = drag.startX - rect.left;
        drag.offsetY = drag.startY - rect.top;

        const ghost = drag.card.cloneNode(true);
        ghost.removeAttribute("id");
        ghost.classList.add("drag-ghost");
        ghost.style.width = `${rect.width}px`;
        // The ghost sits outside .app, so give it the colors it would inherit there.
        const app = $("#app");
        if (app) {
            const styles = getComputedStyle(app);
            for (const name of ["--card", "--line", "--fg", "--fg-soft", "--accent", "--radius", "--hover"]) {
                ghost.style.setProperty(name, styles.getPropertyValue(name));
            }
            ghost.style.color = styles.color;
        }
        document.body.append(ghost);
        drag.ghost = ghost;

        const line = document.createElement("div");
        line.className = "drop-line";
        if (app) line.style.setProperty("--drop", getComputedStyle(app).getPropertyValue("--c1"));
        line.hidden = true;
        document.body.append(line);
        drag.line = line;

        // The slot that opens where the card would land is as tall as the card.
        drag.height = rect.height;
        document.body.style.setProperty("--drop-h", `${rect.height}px`);
        drag.card.classList.add("dragging");
        document.body.classList.add("dragging-card");
        moveDrag(event);
    }

    function moveDrag(event) {
        drag.ghost.style.translate = `${event.clientX - drag.offsetX}px ${event.clientY - drag.offsetY}px`;

        // Scroll the board when the pointer nears its left or right edge.
        const board = $("#board");
        if (board) {
            const bounds = board.getBoundingClientRect();
            if (event.clientX < bounds.left + 60) board.scrollLeft -= 14;
            else if (event.clientX > bounds.right - 60) board.scrollLeft += 14;
        }

        const under = document.elementFromPoint(event.clientX, event.clientY);
        const lane = under?.closest(".lane[data-lane]");
        if (!lane) {
            drag.lane = null;
            drag.line.hidden = true;
            clearSlot();
            return;
        }
        const list = $("[data-cards]", lane);
        const bounds = list.getBoundingClientRect();
        if (event.clientY < bounds.top + 40) list.scrollTop -= 10;
        else if (event.clientY > bounds.bottom - 40) list.scrollTop += 10;

        // The card lands in front of the first card whose middle is below the pointer.
        const cards = [...list.querySelectorAll("[data-task]")].filter((card) => card !== drag.card);
        const next = cards.find((card) => {
            const rect = card.getBoundingClientRect();
            return event.clientY < rect.top + rect.height / 2;
        });
        drag.lane = lane;
        drag.before = next ?? null;

        // Open a slot there: the card below moves down, or the lane grows at its end.
        const open = next ? next.classList.contains("drop-here") : list.classList.contains("drop-end");
        if (!open) {
            clearSlot();
            if (next) next.classList.add("drop-here");
            else list.classList.add("drop-end");
        }
        let y;
        if (next) {
            y = next.getBoundingClientRect().top - drag.height - 7;
        } else if (cards.length) {
            y = cards[cards.length - 1].getBoundingClientRect().bottom + 7;
        } else {
            y = bounds.top + 4;
        }
        const inner = list.getBoundingClientRect();
        const top = Math.max(y, inner.top);
        const bottom = Math.min(y + drag.height, Math.max(inner.bottom, inner.top + drag.height + 8));
        drag.line.hidden = bottom - top < 8;
        drag.line.style.left = `${inner.left + 8}px`;
        drag.line.style.width = `${inner.width - 16}px`;
        drag.line.style.top = `${top}px`;
        drag.line.style.height = `${bottom - top}px`;
    }

    function clearSlot() {
        for (const element of document.querySelectorAll(".drop-here, .drop-end")) {
            element.classList.remove("drop-here", "drop-end");
        }
    }

    function endDrag(commit) {
        const current = drag;
        drag = null;
        if (!current?.active) return;
        current.ghost.remove();
        current.line.remove();
        clearSlot();
        current.card.classList.remove("dragging");
        document.body.classList.remove("dragging-card");
        // The click that ends a drag must not open the card.
        suppressClick = true;
        setTimeout(() => (suppressClick = false), 0);

        if (!commit || !current.lane) return;
        if (!canDrop(current.card, current.lane)) return;
        // Move the card at once. The server's next render confirms or corrects it.
        const list = $("[data-cards]", current.lane);
        const next = current.before?.isConnected ? current.before : null;
        if (current.card.nextElementSibling !== next || current.card.parentElement !== list) {
            list.insertBefore(current.card, next);
        }
        saveMove(current.card, current.lane, next).catch(() => location.reload());
    }

    function canDrop(card, lane) {
        if (lane.dataset.kind === "done" && card.dataset.pending) {
            toast("Everyone must finish their part before this work can move to Done.");
            return false;
        }
        if (lane.dataset.kind !== "done" && card.dataset.finishedParts) {
            toast("Undo a part or add a person to reopen completed shared work.");
            return false;
        }
        return true;
    }

    async function saveMove(card, lane, before) {
        const response = await fetch("/api/move", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({
                task: Number(card.dataset.task),
                lane: Number(lane.dataset.lane),
                before: before ? Number(before.dataset.task) : null,
            }),
        });
        if (!response.ok) throw new Error("Move refused");
    }

    // Use the same ordering contract as drag and drop. Keep focus on the moved card
    // even when the live render replaces it in a different lane.
    let moving = false;
    async function moveCard(card, key) {
        if (moving) return;
        const from = card.closest(".lane");
        const lanes = [...document.querySelectorAll("#board .lane")];
        const horizontal = key === "ArrowLeft" || key === "ArrowRight";
        const step = key === "ArrowUp" || key === "ArrowLeft" ? -1 : 1;
        const lane = horizontal ? lanes[lanes.indexOf(from) + step] : from;
        if (!lane || !canDrop(card, lane)) return;
        const cards = [...lane.querySelectorAll(".card")];
        const index = cards.indexOf(card);
        if (!horizontal && !cards[index + step]) return;
        const next = horizontal ? null : cards[step < 0 ? index - 1 : index + 2];
        const id = card.id;
        const title = $(".card-title", card).textContent;
        const laneName = $("h2", lane).textContent;
        moving = true;
        try {
            await saveMove(card, lane, next);
            toast(`Moved “${title}” ${horizontal ? "to " + laneName : step < 0 ? "up" : "down"}`);
            const deadline = performance.now() + 1500;
            const refocus = () => {
                const current = document.getElementById(id);
                if (document.activeElement !== card && document.activeElement !== document.body) return;
                if (current?.closest(".lane")?.dataset.lane === lane.dataset.lane &&
                    (horizontal || [...current.parentElement.querySelectorAll(".card")].indexOf(current) === index + step)) {
                    current.focus({ preventScroll: true });
                    current.scrollIntoView({ block: "nearest", inline: "nearest" });
                } else if (performance.now() < deadline) requestAnimationFrame(refocus);
            };
            refocus();
        } catch {
            toast("Could not move the card. Check its status and try again.");
        } finally {
            moving = false;
        }
    }

    window.addEventListener("pointerdown", (event) => {
        if (event.button !== 0 || event.pointerType === "touch") return;
        const card = event.target.closest?.(".card[data-task]");
        if (!card) return;
        drag = {
            card,
            startX: event.clientX,
            startY: event.clientY,
            active: false,
        };
    });

    window.addEventListener("pointermove", (event) => {
        if (!drag) return;
        if (!drag.active) {
            const distance = Math.hypot(event.clientX - drag.startX, event.clientY - drag.startY);
            if (distance < DRAG_THRESHOLD) return;
            if (!drag.card.isConnected) {
                drag = null;
                return;
            }
            startDrag(event);
            return;
        }
        event.preventDefault();
        moveDrag(event);
    });

    window.addEventListener("pointerup", () => endDrag(true));
    window.addEventListener("pointercancel", () => endDrag(false));
    window.addEventListener("blur", () => endDrag(false));
    // Links start a native drag unless told not to.
    window.addEventListener("dragstart", (event) => {
        if (event.target.closest?.(".card")) event.preventDefault();
    });

    // ----- Clicks ----------------------------------------------------------------------

    // Runs before every other click handler, so it can call a click off.
    window.addEventListener(
        "click",
        (event) => {
            if (suppressClick) {
                event.preventDefault();
                event.stopImmediatePropagation();
                return;
            }
            const target = event.target instanceof Element ? event.target : null;
            if (!target) return;

            // A step that cannot be taken back is asked about first. The click is held
            // and made again once the answer is yes.
            const confirmer = target.closest("[data-confirm]");
            if (confirmer && confirmer !== confirmed) {
                event.preventDefault();
                event.stopImmediatePropagation();
                // Red for what takes something away for good, whatever the button that asked looks like.
                const step = stepName(confirmer);
                const danger = confirmer.classList.contains("danger") || /^(delete|remove|revoke|leave)\b/i.test(step);
                ask(confirmer.dataset.confirm, step, danger).then((yes) => {
                    if (!yes) {
                        if (confirmer.isConnected && confirmer.getClientRects().length > 0) confirmer.focus({ preventScroll: true });
                        return;
                    }
                    // The page may have drawn the button again while the question was open.
                    const button = confirmer.isConnected ? confirmer : confirmer.id ? document.getElementById(confirmer.id) : null;
                    if (!button) {
                        toast("The page changed meanwhile. Try again.");
                        return;
                    }
                    confirmed = button;
                    button.click();
                    confirmed = null;
                });
                return;
            }

            // A stand-in for a button, like the words shown where a description would be.
            const presser = target.closest("[data-press]");
            if (presser) document.getElementById(presser.dataset.press)?.click();

            // Put the cursor in the field a button points at, once the page has shown it.
            const focuser = target.closest("[data-focus]");
            if (focuser) {
                // The field may take a moment to show, and a hidden field takes no focus.
                const id = focuser.dataset.focus;
                const tryFocus = (tries) => {
                    const field = document.getElementById(id);
                    field?.focus();
                    if (document.activeElement === field && field) {
                        if (field instanceof HTMLTextAreaElement) {
                            field.setSelectionRange(field.value.length, field.value.length);
                        }
                    } else if (tries > 0) {
                        setTimeout(() => tryFocus(tries - 1), 40);
                    }
                };
                setTimeout(() => tryFocus(12), 20);
            }

            // A checklist box in a description: the server changes the text and the page
            // follows. A box that cannot be saved goes back to how it was.
            if (target.matches(".markdown.checkable input[type=checkbox]")) {
                const list = target.closest(".markdown.checkable");
                const boxes = [...list.querySelectorAll("input[type=checkbox]")];
                fetch("/api/check", {
                    method: "POST",
                    headers: { "Content-Type": "application/json" },
                    body: JSON.stringify({ task: Number(list.dataset.task), index: boxes.indexOf(target) }),
                })
                    .then((response) => {
                        if (response.ok) return;
                        target.checked = !target.checked;
                        toast("That change could not be saved. The description may have changed.");
                    })
                    .catch(() => {
                        target.checked = !target.checked;
                        toast("That change could not be saved. Check your connection.");
                    });
                return;
            }

            // Copy what a field or block holds. Without HTTPS the browser's clipboard is
            // not available, so fall back to selecting and copying the old way.
            const copier = target.closest("[data-copy]");
            if (copier) {
                const source = document.getElementById(copier.dataset.copy);
                const text = (source?.value ?? source?.textContent ?? "").replace(/\s+/g, " ").trim();
                const fallback = () => {
                    const field = document.createElement("textarea");
                    field.value = text;
                    field.style.position = "fixed";
                    field.style.opacity = "0";
                    document.body.append(field);
                    field.select();
                    const copied = document.execCommand("copy");
                    field.remove();
                    return copied;
                };
                const done = (copied) => toast(copied ? "Copied" : "Could not copy. Select the text and copy it.");
                if (navigator.clipboard && window.isSecureContext) {
                    navigator.clipboard.writeText(text).then(() => done(true), () => done(fallback()));
                } else {
                    done(fallback());
                }
                return;
            }

            // Adding a label closes its little window, unless the name was turned down.
            if (target.closest("#label-new .btn-primary")) closeLabelWhenAdded();

            if (target.closest("#search-open")) openSearch();
            if (target.closest("#search-close")) {
                pendingSearch = null;
                const opener = searchOpener;
                searchOpener = null;
                requestAnimationFrame(() => {
                    if ($("#panel") || $(".search[data-open]")) return;
                    const back = opener?.isConnected && opener.getClientRects().length && opener !== document.body
                        ? opener : $(".sidebar-show")?.getClientRects().length ? $(".sidebar-show") : $("#search-open");
                    back?.focus({ preventScroll: true });
                });
            }
            // Opening a result closes the search and empties it for the next one.
            if (target.closest(".search-result")) {
                setTimeout(() => {
                    click("#search-close");
                    const field = $("#search-input");
                    if (field) {
                        field.value = "";
                        field.dispatchEvent(new Event("input", { bubbles: true }));
                    }
                }, 0);
            }
            if (target.matches("[data-select]")) {
                target.select();
            }
        },
        true,
    );

    // ----- The sidebar as a drawer on a phone -------------------------------------------

    // On a narrow window the sidebar lies over the page and starts closed. Following a
    // link in it, or tapping the page beside it, closes it again.
    const narrow = window.matchMedia("(max-width: 760px)");
    let drawerOpen = false;
    function syncDrawer() {
        const toggled = Boolean($("#app[data-collapsed]"));
        const open = narrow.matches && toggled;
        const expanded = narrow.matches ? open : !toggled;
        for (const toggle of document.querySelectorAll('[aria-controls="sidebar"]')) {
            toggle.setAttribute("aria-expanded", String(expanded));
        }
        if (open === drawerOpen) return;
        drawerOpen = open;
        const sidebar = $(".sidebar");
        if (sidebar) {
            if (open) {
                sidebar.setAttribute("role", "dialog");
                sidebar.setAttribute("aria-modal", "true");
            } else {
                sidebar.removeAttribute("role");
                sidebar.removeAttribute("aria-modal");
            }
        }
        if ($("main.frame")) $("main.frame").inert = open;
        if (open) $("#sidebar-toggle")?.focus({ preventScroll: true });
        else if (narrow.matches && !$(".search[data-open], #panel")) $(".sidebar-show")?.focus({ preventScroll: true });
    }
    narrow.addEventListener("change", syncDrawer);
    window.addEventListener("click", (event) => {
        const app = $("#app");
        if (!narrow.matches || !app?.hasAttribute("data-collapsed")) return;
        if (!(event.target instanceof Element)) return;
        const inSidebar = event.target.closest(".sidebar");
        const closes = inSidebar
            ? event.target.closest("a[href]")
            : !event.target.closest(".sidebar-show");
        if (closes) click("#sidebar-toggle");
    });

    // ----- Short messages -----------------------------------------------------------------

    // Says something briefly at the bottom of the window, outside the live page.
    // `action` adds a button, such as Undo: { label, run }. Such a message stays longer.
    let toastTimer = 0;
    // ----- Shown once --------------------------------------------------------------------

    // A page that shows something once (a new token, a reset link, why a name was turned
    // down) is reached with a ticket in its address. The ticket is used up by then, so it
    // is taken out of the address, which leaves the page's plain one to copy or reload.
    {
        const tidy = () => {
            const here = new URL(location.href);
            if (here.pathname !== "/settings" && here.pathname !== "/login" && !here.pathname.startsWith("/t/")) return;
            let used = false;
            // On Settings, what came of a change is said once in the same way.
            const once =
                here.pathname === "/settings"
                    ? ["token", "name", "password"]
                    : here.pathname === "/login"
                      ? ["sso"]
                      : ["reset", "rename"];
            for (const ticket of once) {
                if (here.searchParams.has(ticket)) {
                    here.searchParams.delete(ticket);
                    used = true;
                }
            }
            if (used) history.replaceState(history.state, "", here.pathname + here.search + here.hash);
        };
        if (document.readyState === "complete") setTimeout(tidy, 300);
        else window.addEventListener("load", () => setTimeout(tidy, 300));
    }

    // ----- Asking first ------------------------------------------------------------------

    // The button whose held click is being made again after a yes.
    let confirmed = null;
    // What the yes button says: the name of the step, as on the button that asked.
    function stepName(button) {
        const name = [button.dataset.step, button.textContent, button.title, button.getAttribute("aria-label")]
            .map((text) => (text ?? "").replace(/\s+/g, " ").trim())
            .find((text) => text.length > 0 && text.length <= 28);
        return name ?? "Continue";
    }
    // Asks in the page's own dialog and answers true or false. Esc, Cancel, and a click
    // outside all mean no.
    function ask(message, step, danger) {
        return new Promise((resolve) => {
            const box = document.createElement("dialog");
            box.className = "confirm";
            box.setAttribute("aria-labelledby", "confirm-text");
            // The dialog sits outside the board, so it takes the board's surfaces along. Its
            // yes button keeps the standard color: on a red board it would otherwise look
            // like the red of a step that deletes.
            const app = $(".app");
            if (app) {
                const look = getComputedStyle(app);
                for (const token of ["--frame", "--line", "--fg", "--fg-soft", "--hover", "--scrim", "--shadow-pop"]) {
                    const value = look.getPropertyValue(token);
                    if (value) box.style.setProperty(token, value);
                }
            }
            const text = document.createElement("p");
            text.id = "confirm-text";
            text.textContent = message;
            const acts = document.createElement("div");
            acts.className = "confirm-acts";
            const no = document.createElement("button");
            no.type = "button";
            no.className = "btn";
            no.textContent = "Cancel";
            const yes = document.createElement("button");
            yes.type = "button";
            yes.className = danger ? "btn btn-danger" : "btn btn-primary";
            yes.textContent = step;
            acts.append(no, yes);
            box.append(text, acts);
            document.body.append(box);
            let answer = false;
            no.addEventListener("click", () => box.close());
            yes.addEventListener("click", () => {
                answer = true;
                box.close();
            });
            box.addEventListener("click", (event) => {
                if (event.target === box) box.close();
            });
            box.addEventListener("close", () => {
                box.remove();
                resolve(answer);
            });
            box.showModal();
            yes.focus();
        });
    }
    const asking = () => Boolean($("dialog.confirm[open]"));

    function toast(message, action) {
        let box = $("#toast");
        if (!box) {
            box = document.createElement("div");
            box.id = "toast";
            box.className = "toast";
            box.setAttribute("role", "status");
            document.body.append(box);
        }
        box.textContent = message;
        if (action) {
            const button = document.createElement("button");
            button.type = "button";
            button.textContent = action.label;
            button.addEventListener("click", () => {
                delete box.dataset.open;
                action.run();
            });
            box.append(button);
        }
        box.dataset.open = "";
        clearTimeout(toastTimer);
        toastTimer = setTimeout(() => delete box.dataset.open, action ? 9000 : 3200);
    }

    // Sends a change to several work items. Resolves to whether it was saved.
    const sendBulk = (body) =>
        fetch("/api/bulk", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(body),
        }).then((response) => response.ok);

    // Archiving from an open work item can be taken back.
    window.addEventListener("click", (event) => {
        const button = event.target instanceof Element ? event.target.closest("[data-archives]") : null;
        if (!button) return;
        const task = Number(button.dataset.archives);
        const key = button.dataset.key;
        setTimeout(() => {
            toast(`Archived ${key}`, {
                label: "Undo",
                run: () =>
                    sendBulk({ tasks: [task], archive: false }).then(
                        (saved) => toast(saved ? `Restored ${key}` : "That could not be undone. Restore it from the archive."),
                        () => toast("That could not be undone. Check your connection."),
                    ),
            });
        }, 150);
    });

    // A date outside what the field allows is not sent. The field goes back to what it
    // was, and a word says which dates can be chosen.
    window.addEventListener(
        "change",
        (event) => {
            const field = event.target;
            if (!(field instanceof HTMLInputElement) || field.type !== "date" || field.value === "") return;
            if (!field.validity.rangeUnderflow && !field.validity.rangeOverflow) return;
            event.stopImmediatePropagation();
            field.value = field.dataset.bulk ? "" : field.defaultValue;
            toast(`Choose a date between ${field.min} and ${field.max}.`);
        },
        true,
    );

    function hasVisibleText(value) {
        return /[^\s\p{Cc}\p{Default_Ignorable_Code_Point}\u2800]/u.test(value);
    }

    // A name that is cleared goes back to what was saved, with a word about why.
    window.addEventListener(
        "change",
        (event) => {
            const field = event.target;
            if (!(field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement)) return;
            if (!field.dataset.required || hasVisibleText(field.value)) return;
            field.value = field.defaultValue;
            field.dispatchEvent(new Event("input", { bubbles: true }));
            toast(field.dataset.required);
            event.stopPropagation();
        },
        true,
    );

    // A choice that sends its form at once, after asking.
    window.addEventListener("change", (event) => {
        const select = event.target;
        if (!(select instanceof HTMLSelectElement) || !select.dataset.submit) return;
        // The question names what was chosen.
        const chosen = select.selectedOptions[0]?.textContent.trim() ?? "";
        const warning = select.selectedOptions[0]?.dataset.warning;
        const prompt = select.dataset.submit.replace("[board]", () => chosen);
        ask(warning ? prompt + " " + warning : prompt, select.dataset.step ?? "Continue", Boolean(warning)).then((yes) => {
            if (yes) {
                select.form?.requestSubmit();
            } else {
                for (const option of select.options) option.selected = option.defaultSelected;
                if (select.isConnected) select.focus({ preventScroll: true });
            }
        });
    });

    window.addEventListener("keydown", (event) => {
        if (event.key === "Enter" && event.target instanceof Element && event.target.closest("#label-new")) {
            closeLabelWhenAdded();
        }
    });

    // The server empties the name once the label exists, and says so when it does not.
    function closeLabelWhenAdded(tries = 0) {
        const box = document.getElementById("label-new");
        if (!box || !box.matches(":popover-open")) return;
        if ($(".form-error:not([hidden])", box)) return;
        if (tries > 1 && $("input[type=text]", box)?.value === "") return box.hidePopover();
        if (tries < 40) setTimeout(() => closeLabelWhenAdded(tries + 1), 60);
    }

    // A little window that opens with a field in it puts the cursor there.
    window.addEventListener(
        "toggle",
        (event) => {
            if (event.newState !== "open" || !(event.target instanceof Element)) return;
            const field = $("[data-autofocus]", event.target);
            if (field) setTimeout(() => field.focus(), 30);
        },
        true,
    );

    // A choice that is a list of places to go.
    window.addEventListener("change", (event) => {
        const select = event.target;
        if (select instanceof HTMLSelectElement && select.hasAttribute("data-go") && select.value) {
            location.assign(select.value);
        }
    });

    // ----- Changing several rows of the list together ------------------------------------

    const picks = () => [...document.querySelectorAll(".list .pick")];
    const picked = () => picks().filter((box) => box.checked).map((box) => Number(box.value));

    // The rows that are ticked. The page is drawn again after every change, so this is
    // what keeps a selection through one change and into the next.
    const chosen = new Set();
    function keepPicks() {
        const boxes = picks();
        const present = new Set(boxes.map((box) => box.value));
        for (const id of [...chosen]) if (!present.has(id)) chosen.delete(id);
        for (const box of boxes) {
            const on = chosen.has(box.value);
            if (box.checked !== on) box.checked = on;
        }
    }
    const pickAll = (on) => {
        for (const box of picks()) {
            box.checked = on;
            if (on) chosen.add(box.value);
            else chosen.delete(box.value);
        }
        bulkCount();
    };

    function bulkCount() {
        const label = $(".bulk-count");
        if (!label) return;
        const text = `${picked().length} selected`;
        if (label.textContent !== text) label.textContent = text;
    }

    // What the picked rows hold now, to put back if the change is undone.
    const pickedRows = () =>
        picks()
            .filter((box) => box.checked)
            .map((box) => {
                const row = box.closest(".list-row")?.dataset ?? {};
                return {
                    task: Number(box.value),
                    lane: Number(row.lane),
                    position: Number(row.position),
                    assignee: Number(row.assignee),
                    shared: row.shared === "1",
                    pending: row.pending === "1",
                    finishedParts: row.finishedParts === "1",
                    priority: row.priority,
                    kind: row.kind,
                    due: row.due ?? "",
                    labels: (row.labels ?? "").split(",").filter(Boolean).map(Number),
                };
            });

    // The changes that put `rows` back as they were before `change`.
    function reverse(change, rows) {
        const [field, value] = Object.entries(change)[0];
        const tasks = (list) => list.map((row) => row.task);
        if (field === "archive") return [{ tasks: tasks(rows), archive: false }];
        if (field === "add_label") {
            const without = rows.filter((row) => !row.labels.includes(value));
            return without.length ? [{ tasks: tasks(without), remove_label: value }] : [];
        }
        if (field === "remove_label") {
            const having = rows.filter((row) => row.labels.includes(value));
            return having.length ? [{ tasks: tasks(having), add_label: value }] : [];
        }
        // A moved row goes back to its lane and to its place in it.
        if (field === "lane") {
            return rows
                .filter((row) => row.lane !== value)
                .map((row) => ({ tasks: [row.task], lane: row.lane, position: row.position }));
        }
        // One change for each value the rows had.
        const groups = new Map();
        for (const row of rows) {
            if (row[field] === value) continue;
            groups.set(row[field], [...(groups.get(row[field]) ?? []), row.task]);
        }
        return [...groups].map(([was, list]) => ({ tasks: list, [field]: was }));
    }

    function runBulk(change) {
        const picked = pickedRows();
        if (picked.length > 500) {
            toast("Select at most 500 items at a time.");
            return;
        }
        const toDone = change.lane && document.querySelector(`[data-bulk="lane"] option[value="${change.lane}"][data-kind="done"]`);
        if (change.lane && !toDone && picked.some((row) => row.finishedParts)) {
            toast("Deselect completed shared items. Undo a part or add a person to reopen them.");
            return;
        }
        if (toDone && picked.some((row) => row.pending)) {
            toast("Some people still have work to do. Deselect unfinished shared items to move the rest to Done.");
            return;
        }
        // Work that is for each person keeps its people when rows get an assignee.
        const rows = "assignee" in change ? picked.filter((row) => !row.shared) : picked;
        const kept = picked.length - rows.length;
        const tasks = rows.map((row) => row.task);
        if (!tasks.length) {
            if (kept) toast("Work for each person keeps its people. Change them in the work item.");
            return;
        }
        const left = kept ? `. ${kept === 1 ? "1 is" : `${kept} are`} for each person and left as ${kept === 1 ? "it is" : "they are"}` : "";
        const back = reverse(change, rows);
        const count = (number) => (number === 1 ? "1 work item" : `${number} work items`);
        const failed = () => toast("That change could not be saved. Reload and try again.");
        sendBulk({ tasks, ...change })
            .then((saved) => {
                if (!saved) return failed();
                // The rows stay ticked for the next change. Archived rows are gone.
                if (change.archive) pickAll(false);
                const undo = {
                    label: "Undo",
                    run: async () => {
                        try {
                            for (const step of back) {
                                if (!(await sendBulk(step))) return failed();
                            }
                            toast(`Put ${count(tasks.length)} back`);
                        } catch {
                            failed();
                        }
                    },
                };
                const done = change.archive ? "Archived" : "Changed";
                toast(`${done} ${count(tasks.length)}${left}`, back.length ? undo : undefined);
            })
            .catch(failed);
    }

    window.addEventListener("change", (event) => {
        const target = event.target;
        if (!(target instanceof Element)) return;
        if (target.matches(".pick")) {
            if (target.checked) chosen.add(target.value);
            else chosen.delete(target.value);
            bulkCount();
        }
        const field = target.dataset?.bulk;
        if (!field || !(target instanceof HTMLSelectElement || target instanceof HTMLInputElement)) return;
        const value = target.value;
        if (value === "") return;
        if (field === "label") {
            runBulk({ [value.startsWith("-") ? "remove_label" : "add_label"]: Number(value.slice(1)) });
        } else if (field === "lane" || field === "assignee") {
            runBulk({ [field]: Number(value) });
        } else {
            runBulk({ [field]: value });
        }
        target.value = "";
    });

    window.addEventListener("click", (event) => {
        const button = event.target instanceof Element ? event.target.closest("button[data-bulk]") : null;
        if (!button) return;
        const action = button.dataset.bulk;
        if (action === "all" || action === "clear") {
            pickAll(action === "all");
        } else if (action === "no-due") {
            runBulk({ due: "" });
        } else if (action === "archive") {
            runBulk({ archive: true });
        }
    });

    // ----- Picking a teammate after @ -----------------------------------------------------

    // The list sits outside the live page, like the toast, so a re-render does not close it.
    const picker = { box: null, field: null, start: 0, names: [], at: 0 };
    // Where a picked name left the cursor, after its space. A space typed there by habit
    // would be a second one.
    let spaced = null;
    window.addEventListener(
        "beforeinput",
        (event) => {
            const last = spaced;
            spaced = null;
            if (!last || event.target !== last.field || event.data !== " ") return;
            if (last.field.selectionStart === last.at && last.field.value[last.at - 1] === " ") event.preventDefault();
        },
        true,
    );

    function teammates() {
        try {
            return JSON.parse($("#panel")?.dataset.members || "[]");
        } catch {
            return [];
        }
    }

    function closePicker() {
        picker.box?.remove();
        picker.box = null;
        picker.field = null;
    }

    function pickTeammate(name) {
        const field = picker.field;
        if (!field) return;
        const caret = field.selectionStart;
        const rest = field.value.slice(caret);
        // One space follows the name: the one already there, or a new one.
        const text = `@${name}${/^\s/.test(rest) ? "" : " "}`;
        field.value = field.value.slice(0, picker.start) + text + rest;
        const end = picker.start + `@${name} `.length;
        field.setSelectionRange(end, end);
        spaced = { field, at: end };
        closePicker();
        field.dispatchEvent(new Event("input", { bubbles: true }));
        field.focus();
    }

    function drawPicker() {
        if (!picker.box) {
            picker.box = document.createElement("div");
            picker.box.className = "mention-pop";
            picker.box.setAttribute("role", "listbox");
            picker.box.setAttribute("aria-label", "Teammates");
            document.body.append(picker.box);
        }
        picker.box.replaceChildren(
            ...picker.names.map((name, index) => {
                const item = document.createElement("button");
                item.type = "button";
                item.setAttribute("role", "option");
                item.setAttribute("aria-selected", String(index === picker.at));
                item.textContent = name;
                // Keep the cursor in the text while a name is clicked.
                item.addEventListener("mousedown", (event) => {
                    event.preventDefault();
                    pickTeammate(name);
                });
                return item;
            }),
        );
        const rect = picker.field.getBoundingClientRect();
        const height = picker.box.offsetHeight;
        // Under a comment that is being edited are its Save and Cancel buttons, so there
        // the names go above the field when they fit. Elsewhere they go below.
        const editing = !picker.field.matches(".comment-input");
        const fitsAbove = rect.top - height - 4 >= 8;
        const fitsBelow = rect.bottom + 4 + height <= window.innerHeight;
        const below = editing ? !fitsAbove && fitsBelow : fitsBelow;
        picker.box.style.left = `${Math.max(8, Math.min(rect.left, window.innerWidth - 248))}px`;
        picker.box.style.top = `${below ? rect.bottom + 4 : Math.max(8, rect.top - height - 4)}px`;
    }

    function updatePicker(field) {
        const before = field.value.slice(0, field.selectionStart);
        // An @ at the start of a word, then up to two words of a name.
        const match = /(?:^|[\s(])@([^\s@]*(?: [^\s@]*)?)$/.exec(before);
        if (!match) return closePicker();
        const typed = match[1].toLowerCase();
        const names = teammates()
            .filter((name) => {
                const lower = name.toLowerCase();
                return lower.startsWith(typed) || lower.split(/\s+/).some((word) => word.startsWith(typed));
            })
            .slice(0, 6);
        if (!names.length || names.some((name) => name.toLowerCase() === typed)) return closePicker();
        if (picker.field !== field) picker.at = 0;
        picker.field = field;
        picker.start = before.length - match[1].length - 1;
        picker.names = names;
        picker.at = Math.min(picker.at, names.length - 1);
        drawPicker();
    }

    window.addEventListener("input", (event) => {
        const field = event.target;
        if (field instanceof HTMLTextAreaElement && field.hasAttribute("data-mentions")) updatePicker(field);
    });
    window.addEventListener("focusout", (event) => {
        if (event.target === picker.field) setTimeout(closePicker, 120);
    });
    // Runs first, so that Enter picks a name instead of sending the comment.
    window.addEventListener(
        "keydown",
        (event) => {
            if (!picker.box || event.target !== picker.field) return;
            if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                const step = event.key === "ArrowDown" ? 1 : -1;
                picker.at = (picker.at + step + picker.names.length) % picker.names.length;
                drawPicker();
            } else if (event.key === "Enter" || event.key === "Tab") {
                pickTeammate(picker.names[picker.at]);
            } else if (event.key === "Escape") {
                closePicker();
            } else {
                return;
            }
            event.preventDefault();
            event.stopImmediatePropagation();
        },
        true,
    );

    // ----- Picking a work item to link ----------------------------------------------------

    // The Links field of an open work item lists work items as soon as it has the cursor,
    // and narrows the list to what is typed: part of a key or of a title. Like the list
    // of teammates it sits outside the live page.
    const linker = { box: null, field: null, options: [], at: 0, asked: 0, timer: 0, quiet: false };

    function closeLinker() {
        clearTimeout(linker.timer);
        linker.asked += 1;
        linker.field?.setAttribute("aria-expanded", "false");
        linker.field?.removeAttribute("aria-controls");
        linker.field?.removeAttribute("aria-activedescendant");
        linker.box?.remove();
        linker.box = null;
        linker.field = null;
        linker.options = [];
    }

    function pickLink(option) {
        const field = linker.field;
        if (!field) return;
        // The key goes into the field. Enter or the Link button then makes the link, so
        // that how the two stand to each other can still be chosen.
        linker.quiet = true;
        field.value = option.key;
        field.dispatchEvent(new Event("input", { bubbles: true }));
        linker.quiet = false;
        closeLinker();
        field.focus();
    }

    function drawLinker() {
        const field = linker.field;
        if (!field?.isConnected) return closeLinker();
        if (!linker.box) {
            linker.box = document.createElement("div");
            linker.box.id = "link-options";
            linker.box.className = "mention-pop link-pop";
            field.setAttribute("aria-expanded", "true");
            field.setAttribute("aria-controls", linker.box.id);
            linker.box.setAttribute("role", "listbox");
            linker.box.setAttribute("aria-label", "Work items to link");
            document.body.append(linker.box);
        }
        if (!linker.options.length) {
            const none = document.createElement("p");
            none.className = "link-none";
            none.setAttribute("role", "option");
            none.setAttribute("aria-disabled", "true");
            none.textContent = field.value.trim() ? "No work item matches. Type part of a key or a title." : "No other work items on this board yet.";
            linker.box.replaceChildren(none);
        } else {
            linker.box.replaceChildren(
                ...linker.options.map((option, index) => {
                    const item = document.createElement("button");
                    item.type = "button";
                    item.id = `link-option-${index}`;
                    item.tabIndex = -1;
                    item.setAttribute("role", "option");
                    item.setAttribute("aria-selected", String(index === linker.at));
                    if (option.done) item.classList.add("done");
                    const key = document.createElement("span");
                    key.className = "row-id";
                    key.textContent = option.key;
                    const title = document.createElement("span");
                    title.className = "link-title";
                    title.textContent = option.title;
                    item.append(key, title);
                    if (option.board) {
                        const board = document.createElement("span");
                        board.className = "muted";
                        board.textContent = option.board;
                        item.append(board);
                    }
                    // Keep the cursor in the field while a work item is clicked.
                    item.addEventListener("mousedown", (event) => {
                        event.preventDefault();
                        pickLink(option);
                    });
                    item.addEventListener("click", () => pickLink(option));
                    return item;
                }),
            );
            field.setAttribute("aria-activedescendant", `link-option-${linker.at}`);
        }
        placeLinker();
        const active = linker.box?.children[linker.at];
        if (active) active.scrollIntoView({ block: "nearest" });
    }

    // Puts the list under its field, or above it where there is no room below. It is
    // done again when the page behind it moves: the open work item scrolls on its own.
    function placeLinker() {
        const field = linker.field;
        if (!linker.box || !field?.isConnected) return closeLinker();
        const rect = field.getBoundingClientRect();
        // A field that was scrolled out of sight has no place for its list.
        const frame = field.closest(".panel-body")?.getBoundingClientRect();
        if (rect.bottom < 0 || rect.top > window.innerHeight || (frame && (rect.bottom < frame.top || rect.top > frame.bottom))) return closeLinker();
        const width = Math.min(Math.max(rect.width, 300), window.innerWidth - 16);
        linker.box.style.width = `${width}px`;
        const above = rect.top - 12;
        const belowRoom = window.innerHeight - rect.bottom - 12;
        const below = belowRoom >= Math.min(320, linker.box.scrollHeight) || belowRoom >= above;
        linker.box.style.maxHeight = `${Math.max(0, Math.min(320, below ? belowRoom : above))}px`;
        // Keep subpixel precision when the list opens above a field.
        const height = linker.box.getBoundingClientRect().height;
        linker.box.style.left = `${Math.max(8, Math.min(rect.left, window.innerWidth - width - 8))}px`;
        linker.box.style.top = `${below ? rect.bottom + 4 : rect.top - height - 4}px`;
    }

    function askLinker(field, wait) {
        const task = field.closest("#panel")?.dataset.task;
        if (!task) return;
        // Never let a fast Enter pick a suggestion from the previous query.
        closeLinker();
        linker.field = field;
        const asked = ++linker.asked;
        linker.timer = setTimeout(() => {
            fetch(`/api/link-options?task=${encodeURIComponent(task)}&q=${encodeURIComponent(field.value.trim())}`)
                .then((response) => (response.ok ? response.json() : []))
                .then((options) => {
                    // An answer to what was typed since, or after the field was left, is dropped.
                    if (asked !== linker.asked || linker.field !== field || document.activeElement !== field) return;
                    linker.options = options;
                    linker.at = 0;
                    drawLinker();
                })
                .catch(() => {});
        }, wait);
    }

    window.addEventListener("focusin", (event) => {
        const field = event.target;
        if (field instanceof HTMLInputElement && field.matches("input.link-key") && !linker.box) askLinker(field, 0);
    });
    window.addEventListener("click", (event) => {
        const field = event.target;
        if (field instanceof HTMLInputElement && field.matches("input.link-key") && !linker.field) askLinker(field, 0);
    });
    window.addEventListener("input", (event) => {
        const field = event.target;
        if (linker.quiet || !(field instanceof HTMLInputElement) || !field.matches("input.link-key")) return;
        askLinker(field, 120);
    });
    window.addEventListener("focusout", (event) => {
        if (event.target === linker.field) setTimeout(() => document.activeElement !== linker.field && closeLinker(), 120);
    });
    window.addEventListener("resize", () => linker.box && placeLinker());
    // Scrolling in the list itself moves nothing behind it.
    window.addEventListener("scroll", (event) => linker.box && event.target !== linker.box && placeLinker(), true);
    // Runs first, so that Enter picks from the list and Esc closes only the list.
    window.addEventListener(
        "keydown",
        (event) => {
            if (event.target !== linker.field || event.isComposing) return;
            if (!linker.box) {
                if (event.key === "Escape") closeLinker();
                else if (event.key === "Enter" && /^[a-z][a-z0-9]{1,5}-[0-9]+$/i.test(linker.field.value.trim())) {
                    closeLinker();
                    return;
                } else if (event.key !== "Enter") return;
                event.preventDefault();
                event.stopImmediatePropagation();
                return;
            }
            const options = linker.options;
            if ((event.key === "ArrowDown" || event.key === "ArrowUp") && options.length) {
                const step = event.key === "ArrowDown" ? 1 : -1;
                linker.at = (linker.at + step + options.length) % options.length;
                drawLinker();
            } else if (event.key === "Enter" && options.length) {
                const picked = options[linker.at];
                // A whole key that was typed links right away, as it did before the list.
                const typed = linker.field.value.trim().toUpperCase();
                if (typed && options.some((option) => option.key.toUpperCase() === typed)) {
                    closeLinker();
                    return;
                }
                pickLink(picked);
            } else if (event.key === "Escape") {
                closeLinker();
            } else {
                return;
            }
            event.preventDefault();
            event.stopImmediatePropagation();
        },
        true,
    );

    // ----- Search ------------------------------------------------------------------------

    // The search field takes the cursor a moment after it is asked for. What is typed in
    // that moment is kept and put into the field, so fast typing loses nothing.
    let typedAhead = null;
    let searchOpener = null;
    let pendingSearch = null;
    let selectedResult = null;
    window.addEventListener("focusin", (event) => {
        selectedResult = event.target.closest?.(".search-result")?.href ?? null;
    });
    function openSearch() {
        if (!$(".search[data-open]")) searchOpener = document.activeElement;
        typedAhead = "";
        const started = Date.now();
        const settle = () => {
            const field = $("#search-input");
            if (field && $(".search[data-open]")) {
                field.focus();
                if (document.activeElement === field) {
                    if (typedAhead) {
                        field.value += typedAhead;
                        field.dispatchEvent(new Event("input", { bubbles: true }));
                        watchSearch(5);
                    }
                    typedAhead = null;
                    return;
                }
            }
            if (Date.now() - started < 1500) setTimeout(settle, 15);
            else typedAhead = null;
        };
        setTimeout(settle, 0);
    }
    window.addEventListener(
        "keydown",
        (event) => {
            if (typedAhead === null || event.key.length !== 1) return;
            if (event.ctrlKey || event.metaKey || event.altKey || event.target?.id === "search-input") return;
            typedAhead += event.key;
            event.preventDefault();
            event.stopImmediatePropagation();
        },
        true,
    );

    // Typing in the first instant after a page loads can come before the page listens.
    // While the search still shows its opening hint though the field has text, say it again.
    let searchRetry = 0;
    function watchSearch(tries) {
        clearTimeout(searchRetry);
        searchRetry = setTimeout(() => {
            const field = $("#search-input");
            if (!field?.isConnected || !field.value.trim() || !$(".search-results [data-idle]")) return;
            field.dispatchEvent(new Event("input", { bubbles: true }));
            if (tries > 1) watchSearch(tries - 1);
        }, 400);
    }
    window.addEventListener("input", (event) => {
        const field = event.target;
        if (field instanceof HTMLInputElement && field.id === "search-input" && event.isTrusted) watchSearch(5);
    });

    // ----- Comments --------------------------------------------------------------------

    // Enter sends a comment, so it must not also start a new line. Shift+Enter does.
    window.addEventListener("keydown", (event) => {
        if (event.key !== "Enter" || event.shiftKey) return;
        if (event.target instanceof Element && event.target.matches("textarea.comment-input, .comment-edit textarea")) {
            event.preventDefault();
        }
    });

    // ----- The title of the open work item ----------------------------------------------

    // The title wraps like text. Enter saves it instead of starting a new line.
    window.addEventListener("keydown", (event) => {
        if (event.key !== "Enter" || !(event.target instanceof HTMLElement)) return;
        if (!event.target.matches("textarea.panel-title")) return;
        event.preventDefault();
        event.target.blur();
    });

    // A title is one line of text, however it was pasted.
    window.addEventListener("input", (event) => {
        const field = event.target;
        if (field instanceof HTMLTextAreaElement && field.matches(".panel-title") && /[\r\n]/.test(field.value)) {
            field.value = field.value.replace(/\s*[\r\n]+\s*/g, " ");
        }
    });

    // Browsers without field-sizing need the height set by hand.
    if (!CSS.supports("field-sizing", "content")) {
        const fit = (title) => {
            title.style.height = "auto";
            title.style.height = `${title.scrollHeight + 2}px`;
        };
        window.addEventListener("input", (event) => {
            if (event.target instanceof HTMLElement && event.target.matches("textarea.panel-title, textarea.comment-input")) {
                fit(event.target);
            }
        });
        new MutationObserver(() => {
            const title = $("textarea.panel-title");
            if (title && title.dataset.fit !== title.id) {
                title.dataset.fit = title.id;
                fit(title);
            }
        }).observe(document.documentElement, { childList: true, subtree: true });
    }

    // ----- The open work item is a dialog -------------------------------------------------

    // Focus moves into the dialog when it opens, stays inside while it is open, and goes
    // back to where it was when the dialog closes.
    {
        let shown = null;
        let shownKey = "";
        let opener = null;
        // Whether the open work item was picked from the search results. The pick is noted
        // when it is made, since the search has closed by the time the work item shows.
        let bySearch = false;
        const PICKED = "bk-search-pick";
        const searchPick = () => {
            try {
                return Number(sessionStorage.getItem(PICKED) ?? 0);
            } catch {
                return 0;
            }
        };
        window.addEventListener(
            "click",
            (event) => {
                if (!(event.target instanceof Element) || !event.target.closest(".search-result")) return;
                try {
                    sessionStorage.setItem(PICKED, String(Date.now()));
                } catch {
                    // Focus then goes to the page instead of the search button.
                }
            },
            true,
        );
        const tabbable = (root) =>
            [...root.querySelectorAll("a[href], button, input, select, textarea")].filter(
                (item) => !item.disabled && item.tabIndex >= 0 && item.getClientRects().length > 0,
            );
        // Where focus goes when the dialog closes: what opened it, or the card or row of
        // that work item if the page was redrawn meanwhile, or else the page's content.
        const goBack = () => {
            let back = opener instanceof HTMLElement && opener.isConnected && opener !== document.body ? opener : null;
            if (!back && shownKey) {
                const wanted = new RegExp(`[?&]task=${shownKey}(&|$)`, "i");
                back = [...document.querySelectorAll(".frame a[href*='task=']")].find(
                    (link) => wanted.test(link.getAttribute("href") ?? "") && link.getClientRects().length > 0,
                );
            }
            // Found by search and not on this page: back to the search button.
            if (!back && bySearch) {
                back = [...document.querySelectorAll("#search-open")].find((button) => button.getClientRects().length > 0);
            }
            if (!back) {
                back = $(".frame .content");
                back?.setAttribute("tabindex", "-1");
            }
            back?.focus({ preventScroll: true });
        };
        // Going back to another page draws it again a moment later, which can drop the
        // focus that was just set. It is set again then.
        const settle = () => {
            goBack();
            for (const wait of [120, 350, 700]) {
                setTimeout(() => {
                    if (!$("#panel") && document.activeElement === document.body && !asking()) goBack();
                }, wait);
            }
        };
        // A comment that was typed and not sent is kept while this tab is open, and is back
        // in the field when its work item is opened again.
        const draftOf = (task) => `bk-draft-${task}`;
        const keep = (task, text) => {
            try {
                if (text.trim()) sessionStorage.setItem(draftOf(task), text);
                else sessionStorage.removeItem(draftOf(task));
            } catch {
                // Without storage there is no draft to keep.
            }
        };
        const bringBack = (task) => {
            let draft = null;
            try {
                draft = sessionStorage.getItem(draftOf(task));
            } catch {
                return;
            }
            if (!draft) return;
            // A moment later, when the page listens to the field.
            setTimeout(() => {
                const field = $(`#panel[data-task="${task}"] textarea.comment-input`);
                if (!field || field.value) return;
                field.value = draft;
                field.dispatchEvent(new Event("input", { bubbles: true }));
            }, 200);
        };
        window.addEventListener("input", (event) => {
            const field = event.target;
            if (!(field instanceof HTMLTextAreaElement) || !field.matches(".comment-input")) return;
            const task = field.closest("#panel")?.dataset.task;
            if (task) keep(task, field.value);
        });
        // Sending a comment empties the field without an input event.
        const sent = (target) => {
            const task = target.closest?.("#panel")?.dataset.task;
            if (task && target.closest(".comment-new")) keep(task, "");
        };
        window.addEventListener("keydown", (event) => {
            if (event.key === "Enter" && !event.shiftKey && event.target instanceof HTMLElement && event.target.matches("textarea.comment-input")) {
                sent(event.target);
            }
        });
        window.addEventListener("click", (event) => {
            if (event.target instanceof HTMLElement && event.target.closest(".comment-new .btn")) sent(event.target);
        });

        const sync = () => {
            const panel = $("#panel");
            const task = panel?.dataset.task ?? null;
            if (task === shown) return;
            if (panel) {
                if (!panel.contains(document.activeElement)) {
                    if (shown === null) {
                        opener = document.activeElement;
                        bySearch = Date.now() - searchPick() < 5000;
                    }
                    panel.focus({ preventScroll: true });
                }
                shownKey = (panel.querySelector(".panel-key")?.textContent ?? "").trim();
                bringBack(task);
            } else if (!isTyping(document.activeElement)) {
                settle();
            }
            shown = task;
        };
        new MutationObserver(sync).observe(document.documentElement, { childList: true, subtree: true });
        sync();

        // A work item opened from another page (My work, Activity, the start page, search)
        // closes back to that page instead of staying on the work item's board. What is
        // remembered is the page it was opened from and which work item it was, so this
        // holds for the second one as for the first, after a reload, and after going back
        // and forward.
        const CAME = "bk-came-from";
        const came = () => {
            try {
                return JSON.parse(sessionStorage.getItem(CAME) ?? "null");
            } catch {
                return null;
            }
        };
        const forget = () => {
            try {
                sessionStorage.removeItem(CAME);
            } catch {
                // Nothing to forget.
            }
        };
        // Whether one step back is the page the open work item was opened from.
        const cameFromBehind = () => {
            const from = came();
            if (!from || history.length < 2) return false;
            const task = new URLSearchParams(location.search).get("task") ?? "";
            if (from.path !== location.pathname || from.task.toLowerCase() !== task.toLowerCase()) return false;
            // Where the browser can tell what one step back is, it has to be that page.
            const steps = window.navigation?.entries?.();
            const at = window.navigation?.currentEntry?.index;
            if (steps && typeof at === "number" && at >= 0) {
                const behind = steps[at - 1];
                if (!behind?.url || new URL(behind.url).pathname !== from.from) return false;
            }
            return true;
        };
        // Going back takes a moment, in which the work item is still on the page. A second
        // Esc or click in that moment must not follow its close link to the board, so the
        // link that was just used is ignored. The next work item has a link of its own.
        let left = null;
        let leaving = 0;
        window.addEventListener(
            "click",
            (event) => {
                const link = event.target instanceof Element ? event.target.closest("a[href]") : null;
                if (!link || event.button > 0 || event.ctrlKey || event.metaKey || event.shiftKey) return;
                if (link.id === "panel-close" || link.classList.contains("modal-scrim")) {
                    if (left === link && Date.now() - leaving < 3000) {
                        event.preventDefault();
                        event.stopImmediatePropagation();
                        return;
                    }
                    if (cameFromBehind()) {
                        event.preventDefault();
                        event.stopImmediatePropagation();
                        left = link;
                        leaving = Date.now();
                        history.back();
                    }
                    forget();
                    return;
                }
                const to = new URL(link.href, location.href);
                const task = to.searchParams.get("task");
                if (!link.closest("#panel") && to.origin === location.origin && task && to.pathname !== location.pathname) {
                    try {
                        sessionStorage.setItem(CAME, JSON.stringify({ from: location.pathname, path: to.pathname, task }));
                    } catch {
                        // Closing then stays on the board.
                    }
                } else if (to.origin === location.origin && link.target !== "_blank") {
                    forget();
                }
            },
            true,
        );

        window.addEventListener("keydown", (event) => {
            if (event.key !== "Tab" || event.defaultPrevented) return;
            const panel = $("#panel");
            if (!panel || asking() || $(".search[data-open]") || document.querySelector(":popover-open")) return;
            const items = tabbable(panel);
            if (!items.length) return;
            const first = items[0];
            const last = items[items.length - 1];
            const at = document.activeElement;
            let next = null;
            if (!panel.contains(at) || at === panel) next = event.shiftKey ? last : first;
            else if (event.shiftKey && at === first) next = last;
            else if (!event.shiftKey && at === last) next = first;
            if (next) {
                event.preventDefault();
                next.focus();
            }
        });
    }

    // While results refresh, an Enter may fall between two renders. Only follow it
    // for the same search, and only while focus is still in that search.
    function finishSearch() {
        if (!pendingSearch) return;
        const { field, query, deadline, href } = pendingSearch;
        if (performance.now() > deadline || !$(".search[data-open]") ||
            (document.activeElement !== field && document.activeElement !== document.body) || field.value.trim() !== query) {
            pendingSearch = null;
            return;
        }
        const result = href ? [...document.querySelectorAll(".search-result")].find((item) => item.href === href) : $(".search-result");
        if (result?.dataset.query === query) {
            pendingSearch = null;
            result.click();
        }
    }

    // Every filter link includes the other choices as of the last render. Rapid taps
    // must use the refreshed links or a later tap can undo an earlier one.
    const filterQueue = [];
    let applyingFilter = false;
    window.addEventListener("click", (event) => {
        const link = event.target.closest?.(".filter-col a[data-topcoat-link]");
        if (!link || event.defaultPrevented || event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
        if (applyingFilter) {
            event.preventDefault();
            event.stopImmediatePropagation();
            filterQueue.push(link);
            return;
        }
        applyingFilter = true;
        const before = link.href;
        const deadline = performance.now() + 4000;
        function nextFilter() {
            if (!link.isConnected || performance.now() > deadline) {
                filterQueue.length = 0;
                applyingFilter = false;
            } else if (link.href === before) {
                requestAnimationFrame(nextFilter);
            } else {
                applyingFilter = false;
                while (filterQueue.length) {
                    const next = filterQueue.shift();
                    if (next.isConnected) {
                        next.click();
                        break;
                    }
                }
            }
        }
        requestAnimationFrame(nextFilter);
    }, true);

    // ----- Keyboard --------------------------------------------------------------------

    window.addEventListener("keydown", (event) => {
        // While a question is open, keys are its own: Esc and Enter answer it.
        if (asking()) return;
        const mod = event.ctrlKey || event.metaKey;
        const key = event.key.toLowerCase();
        if (event.target.matches?.('#panel [role="tab"]') && ["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) {
            event.preventDefault();
            const tabs = [...event.target.parentElement.querySelectorAll('[role="tab"]')];
            const step = event.key === "ArrowRight" ? 1 : -1;
            const index = event.key === "Home" ? 0 : event.key === "End" ? tabs.length - 1
                : (tabs.indexOf(event.target) + step + tabs.length) % tabs.length;
            tabs[index].focus();
            tabs[index].click();
            return;
        }
        if (event.altKey && event.shiftKey && event.key.startsWith("Arrow") &&
            event.target.matches?.(".card[data-task]") && !$("#panel, .search[data-open]")) {
            event.preventDefault();
            moveCard(event.target, event.key);
            return;
        }
        if (event.key === "Enter" && event.target.matches?.(".quick-add input") && !hasVisibleText(event.target.value)) {
            toast("Type a title to add a work item.");
            return;
        }

        // Arrow keys walk the search results. Enter in the field opens the first one.
        if ($(".search[data-open]") && ["ArrowDown", "ArrowUp", "Enter"].includes(event.key)) {
            const results = [...document.querySelectorAll(".search-result")];
            const field = $("#search-input");
            const at = results.indexOf(document.activeElement);
            if (event.key === "Enter") {
                if ((event.target === field || event.target === document.body) && field?.value.trim() && !event.isComposing) {
                    event.preventDefault();
                    pendingSearch = { field, query: field.value.trim(), href: selectedResult, deadline: performance.now() + 2000 };
                    finishSearch();
                }
                return;
            }
            event.preventDefault();
            const next = at + (event.key === "ArrowDown" ? 1 : -1);
            if (next < 0) field?.focus();
            else results[Math.min(next, results.length - 1)]?.focus();
            return;
        }
        if (mod && key === "k") {
            if (!$("#search-open")) return;
            event.preventDefault();
            click("#search-open");
            return;
        }
        // Alt+1..9 (and Ctrl+1..9 where the browser lets it through) switch boards.
        const digit = /^Digit([1-9])$/.exec(event.code);
        if (digit && (event.altKey || mod) && !event.shiftKey) {
            const board = $(`.board-link[data-board="${digit[1]}"]`);
            if (board) {
                event.preventDefault();
                board.click();
            }
            return;
        }
        if (mod && key === "enter" && event.target.id === "notes-input") {
            event.preventDefault();
            click("#notes-save");
            return;
        }
        if (event.key === "Escape") {
            if ($(".search[data-open]")) {
                click("#search-close");
            } else if (document.querySelector(":popover-open")) {
                return; // The browser closes the popover.
            } else if (narrow.matches && $("#app[data-collapsed]") && !$("#panel")) {
                click("#sidebar-toggle");
            } else if (event.target.id === "notes-input") {
                // Leaving the editor with Esc keeps what was typed; Cancel drops it.
                click("#notes-leave");
            } else if (isTyping(event.target)) {
                // In the open work item, Esc leaves a text field first and closes on the next
                // press. From a choice, a date or the comment field it closes right away.
                const field = event.target;
                const panel = $("#panel");
                const inside = panel?.contains(field);
                const writing =
                    field.isContentEditable ||
                    field.tagName === "TEXTAREA" ||
                    (field.tagName === "INPUT" && /^(text|search|email|password|url|number)$/.test(field.type));
                // An unsent comment is kept, so nothing is lost by closing from its field.
                if (inside && (!writing || field.matches("textarea.comment-input"))) {
                    click("#panel-close");
                } else {
                    field.blur();
                    if (inside) panel.focus({ preventScroll: true });
                }
            } else {
                click("#panel-close");
            }
            return;
        }
        if (isTyping(event.target) || mod || event.altKey) return;
        if (key === "/") {
            event.preventDefault();
            click("#search-open");
        } else if (event.key === "?") {
            if (!$("#keys-open")) return;
            event.preventDefault();
            click("#keys-open");
        } else if (key === "[") {
            if (!$("#sidebar-toggle")) return;
            event.preventDefault();
            click("#sidebar-toggle");
        } else if (key === "c" && !$("#panel")) {
            // New work starts in To Do, the same place an agent's new work item lands.
            const field = $('.lane[data-kind="todo"] .quick-add input') ?? $(".quick-add input");
            if (field) {
                event.preventDefault();
                field.focus();
            }
        }
    });

    // ----- Swiping between boards -------------------------------------------------------

    // A two-finger sideways swipe over the sidebar goes to the next or previous board.
    let swipe = 0;
    let swipeLocked = false;
    let swipeReset = 0;
    window.addEventListener(
        "wheel",
        (event) => {
            if (!event.target.closest?.(".sidebar")) return;
            if (Math.abs(event.deltaX) <= Math.abs(event.deltaY)) return;
            clearTimeout(swipeReset);
            swipeReset = setTimeout(() => {
                swipe = 0;
                swipeLocked = false;
            }, 220);
            if (swipeLocked) return;
            swipe += event.deltaX;
            if (Math.abs(swipe) < 90) return;
            const boards = [...document.querySelectorAll(".board-link")];
            const current = boards.findIndex((board) => board.hasAttribute("data-current"));
            const target = current < 0 ? null : boards[current + (swipe > 0 ? 1 : -1)];
            swipeLocked = true;
            swipe = 0;
            target?.click();
        },
        { passive: true },
    );

    // ----- Theme sliders ----------------------------------------------------------------

    // Show the effect while a slider moves. Letting go saves it.
    window.addEventListener("input", (event) => {
        const name = event.target.dataset?.liveVar;
        if (name) $("#app")?.style.setProperty(name, event.target.value);
    });

    // ----- Relative times ----------------------------------------------------------------

    const relative = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });
    const absolute = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

    function describe(date) {
        const seconds = (date.getTime() - Date.now()) / 1000;
        const ago = Math.abs(seconds);
        if (ago < 45) return "just now";
        if (ago < 3600) return relative.format(Math.round(seconds / 60), "minute");
        if (ago < 86400) return relative.format(Math.round(seconds / 3600), "hour");
        if (ago < 7 * 86400) return relative.format(Math.round(seconds / 86400), "day");
        return new Intl.DateTimeFormat(undefined, {
            month: "short",
            day: "numeric",
            year: date.getFullYear() === new Date().getFullYear() ? undefined : "numeric",
        }).format(date);
    }

    function refreshTimes() {
        for (const element of document.querySelectorAll("time[data-relative]")) {
            const date = new Date(element.dateTime);
            if (Number.isNaN(date.getTime())) continue;
            const text = describe(date);
            if (element.textContent !== text) element.textContent = text;
            const title = absolute.format(date);
            if (element.title !== title) element.title = title;
        }
    }

    // When a work item opens, the board gets narrower. Bring its lane into view whole,
    // so no lane is left cut in half beside it.
    let shownCard = "";
    function showOpenCard() {
        const card = $(".card.selected");
        const id = card?.id ?? "";
        if (id === shownCard) return;
        shownCard = id;
        const lane = card?.closest(".lane");
        const board = $("#board");
        if (!lane || !board) return;
        const inner = lane.getBoundingClientRect();
        const outer = board.getBoundingClientRect();
        if (inner.left < outer.left + 8 || inner.right > outer.right - 8) {
            board.scrollLeft += inner.left - outer.left - 16;
        }
        card.scrollIntoView({ block: "nearest", inline: "nearest" });
    }

    // The tab says where it is: the open work item, else the board or page.
    function nameTab() {
        const text = (selector) => $(selector)?.textContent.replace(/\s+/g, " ").trim() || "";
        const key = text("#panel .panel-key");
        const item = key ? `${key} ${$("#panel textarea.panel-title")?.value ?? ""}`.trim() : "";
        const board = text(".topbar h1 .board-name");
        const view = text(".topbar h1 > .muted:last-child").replace(/^\/\s*/, "");
        const place = board ? (view && view !== "Board" ? `${board} ${view}` : board) : text(".topbar h1");
        const title = [item || place, "Bitop Kanban"].filter(Boolean).join(" · ");
        if (document.title !== title) document.title = title;
    }

    // ----- Lane tabs on a phone ----------------------------------------------------------

    // The tab of the lane at the left edge of the board is the one that is on.
    function markLaneTab() {
        const board = $("#board");
        const tabs = [...document.querySelectorAll(".lane-tab")];
        if (!board || !tabs.length || !tabs[0].offsetParent) return;
        const left = board.getBoundingClientRect().left;
        let nearest = null;
        let distance = Infinity;
        for (const lane of board.querySelectorAll(".lane[data-lane]")) {
            const away = Math.abs(lane.getBoundingClientRect().left - left - 12);
            if (away < distance) {
                distance = away;
                nearest = lane.dataset.lane;
            }
        }
        // At the far end the last lane cannot reach the left edge, yet it is the one in view.
        if (board.scrollLeft + board.clientWidth >= board.scrollWidth - 4 && board.scrollLeft > 0) {
            const lanes = board.querySelectorAll(".lane[data-lane]");
            const last = lanes[lanes.length - 1];
            if (last && last.getBoundingClientRect().left < left + board.clientWidth / 2) nearest = last.dataset.lane;
        }
        for (const tab of tabs) {
            const on = tab.dataset.laneTab === nearest;
            if (tab.classList.contains("on") !== on) {
                tab.classList.toggle("on", on);
                if (on) tab.scrollIntoView({ block: "nearest", inline: "nearest" });
            }
            if (tab.getAttribute("aria-current") !== String(on)) tab.setAttribute("aria-current", String(on));
        }
    }

    // A board on a phone opens on its first lane that has work, not on an empty one. This
    // happens once for each visit to a board, before the reader has moved it.
    let landedOn = "";
    function landOnWork() {
        const board = $("#board");
        const tab = $(".lane-tab");
        if (!board) landedOn = "";
        if (!board || !tab || !tab.offsetParent) return;
        if (landedOn === location.pathname) return;
        landedOn = location.pathname;
        if (board.scrollLeft > 0) return;
        const lanes = [...board.querySelectorAll(".lane[data-lane]")];
        const first = lanes.find((lane) => lane.querySelector("[data-task]"));
        if (!first || first === lanes[0]) return;
        board.scrollTo({
            left: first.getBoundingClientRect().left - board.getBoundingClientRect().left - 12,
            behavior: "auto",
        });
    }

    window.addEventListener("click", (event) => {
        const tab = event.target instanceof Element ? event.target.closest(".lane-tab") : null;
        if (!tab) return;
        const lane = $(`#board .lane[data-lane="${tab.dataset.laneTab}"]`);
        const board = $("#board");
        if (!lane || !board) return;
        const smooth = !window.matchMedia("(prefers-reduced-motion: reduce)").matches;
        board.scrollTo({
            left: board.scrollLeft + lane.getBoundingClientRect().left - board.getBoundingClientRect().left - 12,
            behavior: smooth ? "smooth" : "auto",
        });
    });

    // ----- The sidebar says when there is more below --------------------------------------

    window.addEventListener("click", (event) => {
        if (!(event.target instanceof Element) || !event.target.closest(".more-below")) return;
        const box = $(".side-scroll");
        const smooth = !window.matchMedia("(prefers-reduced-motion: reduce)").matches;
        box?.scrollBy({ top: box.clientHeight * 0.8, behavior: smooth ? "smooth" : "auto" });
    });

    function markMore() {
        const box = $(".side-scroll");
        if (!box) return;
        const more = box.scrollHeight - box.scrollTop - box.clientHeight > 12;
        if (box.hasAttribute("data-more") !== more) box.toggleAttribute("data-more", more);
    }

    let scrollQueued = false;
    window.addEventListener(
        "scroll",
        (event) => {
            const target = event.target;
            if (!(target instanceof Element) || !(target.id === "board" || target.classList.contains("side-scroll"))) {
                return;
            }
            if (scrollQueued) return;
            scrollQueued = true;
            requestAnimationFrame(() => {
                scrollQueued = false;
                markLaneTab();
                markMore();
            });
        },
        { capture: true, passive: true },
    );
    window.addEventListener("resize", () => {
        markLaneTab();
        markMore();
    });

    let refreshQueued = false;
    function queueRefresh() {
        if (refreshQueued) return;
        refreshQueued = true;
        requestAnimationFrame(() => {
            refreshQueued = false;
            if (linker.field && !linker.field.isConnected) closeLinker();
            if (linker.box) {
                const field = linker.field;
                if (field.getAttribute("aria-expanded") !== "true") field.setAttribute("aria-expanded", "true");
                if (!field.hasAttribute("aria-controls")) field.setAttribute("aria-controls", linker.box.id);
                if (linker.options.length && !field.hasAttribute("aria-activedescendant")) {
                    field.setAttribute("aria-activedescendant", `link-option-${linker.at}`);
                }
            }
            syncDrawer();
            finishSearch();
            refreshTimes();
            showOpenCard();
            keepPicks();
            bulkCount();
            nameTab();
            landOnWork();
            markLaneTab();
            markMore();
        });
    }

    function start() {
        syncDrawer();
        landOnWork();
        markLaneTab();
        markMore();
        nameTab();
        refreshTimes();
        showOpenCard();
        // A form that came back with a problem says so where it can be seen. This waits
        // for the browser to finish placing the page, which would scroll it back up.
        const showProblem = () => $("main .form-error:not([hidden])")?.scrollIntoView({ block: "center" });
        showProblem();
        setTimeout(showProblem, 150);
        window.addEventListener("load", () => setTimeout(showProblem, 50), { once: true });
        // A render can also take away what this script marked on an element, so marks are
        // watched too. Every refresh sets only what differs, so this settles at once.
        new MutationObserver(queueRefresh).observe(document.body, {
            childList: true,
            subtree: true,
            characterData: true,
            attributes: true,
            attributeFilter: ["data-more", "class", "data-collapsed", "aria-expanded", "data-query"],
        });
        setInterval(refreshTimes, 60_000);
    }

    if (document.readyState === "loading") {
        document.addEventListener("DOMContentLoaded", start);
    } else {
        start();
    }
})();
