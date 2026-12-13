"""Windows picker opened by either Loopdeck tray binding command."""

from contextlib import closing
from pathlib import Path
import sqlite3
import tkinter as tk
from tkinter import messagebox, ttk

from session_catalog import discover_conversations
from session_state import bind, connect_state, snapshots


def show_picker(slot):
    root = tk.Tk()
    root.title(f"Loopdeck - 綁定第 {slot[-1]} 格")
    root.geometry("680x440")
    root.minsize(480, 320)

    with closing(connect_state()) as db:
        current = snapshots(db).get(slot)
    records = discover_conversations()
    clients = {"codex": "Codex Desktop", "claude": "Claude Desktop"}

    frame = ttk.Frame(root, padding=14)
    frame.pack(fill="both", expand=True)
    search = tk.StringVar()
    ttk.Label(frame, text="搜尋對話或專案").pack(anchor="w")
    search_box = ttk.Entry(frame, textvariable=search)
    search_box.pack(fill="x", pady=(4, 10))

    list_frame = ttk.Frame(frame)
    list_frame.pack(fill="both", expand=True)
    tree = ttk.Treeview(list_frame, columns=("client", "chat", "project"), show="headings",
                        selectmode="browse")
    for name, title, width in [
        ("client", "客戶端", 115), ("chat", "對話", 330), ("project", "專案", 140),
    ]:
        tree.heading(name, text=title)
        tree.column(name, width=width, minwidth=80, stretch=name != "client")
    scroll = ttk.Scrollbar(list_frame, orient="vertical", command=tree.yview)
    tree.configure(yscrollcommand=scroll.set)
    scroll.pack(side="right", fill="y")
    tree.pack(side="left", fill="both", expand=True)

    footer = ttk.Frame(frame)
    footer.pack(fill="x", pady=(10, 0))
    hint = tk.StringVar()
    ttk.Label(footer, textvariable=hint).pack(side="left")
    ttk.Button(footer, text="取消", command=root.destroy).pack(side="right")

    def choose(_event=None):
        selection = tree.selection()
        if not selection:
            return
        item = records[int(selection[0])]
        try:
            bind(slot, item.client, item.identifier, item.title)
        except (OSError, ValueError, sqlite3.Error) as error:
            messagebox.showerror("無法綁定對話", str(error), parent=root)
            return
        root.destroy()

    choose_button = ttk.Button(footer, text="綁定", command=choose)
    choose_button.pack(side="right", padx=(0, 8))

    def selected(_event=None):
        choose_button.state(["!disabled"] if tree.selection() else ["disabled"])

    def populate(*_args):
        tree.delete(*tree.get_children())
        query = search.get().strip().casefold()
        for index, item in enumerate(records):
            client = clients[item.client]
            if query not in f"{client} {item.title} {item.project}".casefold():
                continue
            tree.insert("", "end", iid=str(index), values=(
                client, item.title, Path(item.project).name if item.project else "",
            ))
            if current and current[0] == item.client and current[1] in (item.identifier, item.hook_id):
                tree.selection_set(str(index))
                tree.see(str(index))
        hint.set(f"{len(tree.get_children())} 個對話")
        selected()

    search.trace_add("write", populate)
    tree.bind("<<TreeviewSelect>>", selected)
    tree.bind("<Double-1>", choose)
    root.bind("<Return>", choose)
    root.bind("<Escape>", lambda _event: root.destroy())
    populate()
    root.lift()
    search_box.focus_set()
    root.mainloop()
