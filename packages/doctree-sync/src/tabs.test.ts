import { describe, expect, test } from "bun:test";
import { Awareness } from "y-protocols/awareness";
import * as Y from "yjs";
import { openDoc } from "./persist";
import { MemoryDocStore } from "./store";
import { TabChannel, type TabMessage, type TabPort } from "./tabs";

/** Tabs in one browser: every message reaches every other port, asynchronously like BroadcastChannel. */
function bus() {
  const ports = new Set<TabPort>();
  const open = (): TabPort => {
    const port: TabPort = {
      onmessage: null,
      postMessage(msg: TabMessage) {
        const copy = structuredClone(msg);
        for (const p of ports) if (p !== port) queueMicrotask(() => p.onmessage?.({ data: copy }));
      },
      close() {
        ports.delete(port);
      },
    };
    ports.add(port);
    return port;
  };
  return { open };
}

const settle = () => new Promise((r) => setTimeout(r, 5));

describe("TabChannel", () => {
  test("a tab opening a doc catches up, and edits flow both ways", async () => {
    const b = bus();
    const one = new TabChannel(b.open());
    const two = new TabChannel(b.open());
    const d1 = new Y.Doc();
    d1.getText("t").insert(0, "hello");
    one.attach("p", d1);
    const d2 = new Y.Doc();
    d2.getText("t").insert(0, "offline ");
    two.attach("p", d2);
    await settle();
    expect(d1.getText("t").toString()).toBe(d2.getText("t").toString());
    expect(d1.getText("t").toString()).toContain("hello");
    expect(d1.getText("t").toString()).toContain("offline");

    d2.getText("t").insert(0, "!");
    await settle();
    expect(d1.getText("t").toString().startsWith("!")).toBe(true);
  });

  test("detached docs stop receiving, and peers hear about it", async () => {
    const b = bus();
    const closed: string[] = [];
    const one = new TabChannel(b.open(), { onPeerClose: (oid) => closed.push(oid) });
    const two = new TabChannel(b.open());
    const d1 = new Y.Doc();
    const d2 = new Y.Doc();
    one.attach("p", d1);
    const detach = two.attach("p", d2);
    await settle();
    detach();
    d1.getText("t").insert(0, "x");
    await settle();
    expect(d2.getText("t").toString()).toBe("");
    expect(closed).toEqual(["p"]);
  });

  test("cursors are relayed, including to a tab that opens later", async () => {
    const b = bus();
    const one = new TabChannel(b.open());
    const two = new TabChannel(b.open());
    const d1 = new Y.Doc();
    const a1 = new Awareness(d1);
    a1.setLocalStateField("user", { name: "Ann" });
    one.attach("p", d1, a1);
    const d2 = new Y.Doc();
    const a2 = new Awareness(d2);
    two.attach("p", d2, a2);
    await settle();
    expect(a2.getStates().get(d1.clientID)).toEqual({ user: { name: "Ann" } });
    a2.setLocalStateField("user", { name: "Bob" });
    await settle();
    expect(a1.getStates().get(d2.clientID)).toEqual({ user: { name: "Bob" } });
  });

  test("edits from another tab are not saved twice", async () => {
    const b = bus();
    const store = new MemoryDocStore();
    const one = new TabChannel(b.open());
    const two = new TabChannel(b.open());
    const p1 = openDoc(store, "p");
    const p2 = openDoc(store, "p");
    await Promise.all([p1.ready, p2.ready]);
    one.attach("p", p1.doc);
    two.attach("p", p2.doc);
    p1.doc.getText("t").insert(0, "abc");
    await settle();
    await Promise.all([p1.flush(), p2.flush()]);
    expect(p2.doc.getText("t").toString()).toBe("abc");
    expect(store.size("p")).toBe(1);
  });

  test("a new leader's hello makes everyone re-announce", async () => {
    const b = bus();
    const opened: string[] = [];
    const leader = new TabChannel(b.open(), { onPeerOpen: (oid) => opened.push(oid) });
    const follower = new TabChannel(b.open());
    follower.attach("a", new Y.Doc());
    follower.attach("b", new Y.Doc());
    await settle();
    opened.length = 0;
    leader.hello();
    await settle();
    expect(opened.sort()).toEqual(["a", "b"]);
  });
});

describe("TabChannel batching", () => {
  test("many docs opened in one tick go as one message, and all of them catch up", async () => {
    const ports: TabMessage[] = [];
    const b = bus();
    const one = new TabChannel(b.open());
    const docs1 = Array.from({ length: 300 }, (_, i) => {
      const d = new Y.Doc();
      d.getText("t").insert(0, `doc ${i}`);
      one.attach(`row-${i}`, d);
      return d;
    });
    await settle();
    // A second tab opens the same docs, all at once.
    const port = b.open();
    const send = port.postMessage.bind(port);
    port.postMessage = (m) => {
      ports.push(m);
      send(m);
    };
    const two = new TabChannel(port);
    const docs2 = Array.from({ length: 300 }, (_, i) => {
      const d = new Y.Doc();
      two.attach(`row-${i}`, d);
      return d;
    });
    await settle();
    expect(ports).toHaveLength(1);
    expect(ports[0]!.t).toBe("batch");
    docs2.forEach((d, i) => expect(d.getText("t").toString()).toBe(docs1[i]!.getText("t").toString()));
    // Edits still flow one by one.
    docs1[7]!.getText("t").insert(0, "!");
    await settle();
    expect(docs2[7]!.getText("t").toString()).toBe("!doc 7");
  });

  test("leaving sends at once, without waiting for the end of the tick", () => {
    const sent: TabMessage[] = [];
    const tab = new TabChannel({ onmessage: null, postMessage: (m) => sent.push(m), close() {} });
    tab.attach("p", new Y.Doc());
    tab.leave();
    expect(sent).toHaveLength(1);
    const m = sent[0]!;
    expect(m.t === "batch" ? m.messages.map((x) => x.t) : [m.t]).toEqual(["open", "bye"]);
  });
});
