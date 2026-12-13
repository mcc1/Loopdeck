"use strict";
const test = require("node:test");
const assert = require("node:assert");
const net = require("node:net");
const crypto = require("node:crypto");
const { WsClient } = require("../wsclient");

const GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

// Independent server-side framing (written separately from the client under test).
function serverFrame(opcode, payload, fin = true) {
  const len = payload.length;
  let head;
  if (len < 126) head = Buffer.from([(fin ? 0x80 : 0) | opcode, len]);
  else if (len < 65536) { head = Buffer.alloc(4); head[0] = (fin ? 0x80 : 0) | opcode; head[1] = 126; head.writeUInt16BE(len, 2); }
  else { head = Buffer.alloc(10); head[0] = (fin ? 0x80 : 0) | opcode; head[1] = 127; head.writeBigUInt64BE(BigInt(len), 2); }
  return Buffer.concat([head, payload]);
}

function parseClientFrames(state, chunk, onFrame) {
  state.buf = Buffer.concat([state.buf, chunk]);
  for (;;) {
    const b = state.buf;
    if (b.length < 2) return;
    assert.ok(b[1] & 0x80, "client frames must be masked");
    let len = b[1] & 0x7f, off = 2;
    if (len === 126) { if (b.length < 4) return; len = b.readUInt16BE(2); off = 4; }
    else if (len === 127) { if (b.length < 10) return; len = Number(b.readBigUInt64BE(2)); off = 10; }
    if (b.length < off + 4 + len) return;
    const mask = b.subarray(off, off + 4);
    const payload = Buffer.from(b.subarray(off + 4, off + 4 + len));
    for (let i = 0; i < len; i++) payload[i] ^= mask[i % 4];
    onFrame(b[0] & 0x0f, payload);
    state.buf = b.subarray(off + 4 + len);
  }
}

function startServer(onConn, { badAccept = false } = {}) {
  return new Promise((resolve) => {
    const server = net.createServer((sock) => {
      let head = Buffer.alloc(0);
      const state = { buf: Buffer.alloc(0) };
      let upgraded = false;
      sock.on("error", () => {});
      sock.on("data", (d) => {
        if (upgraded) return parseClientFrames(state, d, (op, p) => sock.emit("frame", op, p));
        head = Buffer.concat([head, d]);
        const end = head.indexOf("\r\n\r\n");
        if (end < 0) return;
        const key = /sec-websocket-key: (.+)\r\n/i.exec(head.toString())[1].trim();
        assert.ok(!/origin:/i.test(head.toString()), "Node client must not send Origin");
        const accept = badAccept ? "AAAA" : crypto.createHash("sha1").update(key + GUID).digest("base64");
        sock.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
        upgraded = true;
        onConn(sock);
        const rest = head.subarray(end + 4);
        if (rest.length) parseClientFrames(state, rest, (op, p) => sock.emit("frame", op, p));
      });
    });
    server.listen(0, "127.0.0.1", () => resolve(server));
  });
}

test("round trip: masked client text, small/medium/large and fragmented server frames, ping, close", async () => {
  const big = "x".repeat(70000);
  const server = await startServer((sock) => {
    sock.on("frame", (op, payload) => {
      if (op === 0x1) {
        assert.strictEqual(payload.toString(), '{"type":"hello"}');
        sock.write(serverFrame(0x1, Buffer.from("small")));
        sock.write(serverFrame(0x1, Buffer.from("m".repeat(300))));
        sock.write(serverFrame(0x1, Buffer.from(big)));
        // fragmented message split over two frames and two TCP writes
        const f1 = serverFrame(0x1, Buffer.from("frag-"), false);
        sock.write(f1.subarray(0, 3));
        setTimeout(() => {
          sock.write(f1.subarray(3));
          sock.write(serverFrame(0x0, Buffer.from("ment")));
          sock.write(serverFrame(0x9, Buffer.from("ping!")));
        }, 20);
      } else if (op === 0xa) {
        assert.strictEqual(payload.toString(), "ping!");
        sock.write(serverFrame(0x8, Buffer.from([0x03, 0xe8])));
      } else if (op === 0x8) {
        sock.end();
      }
    });
  });
  const received = [];
  const c = new WsClient({ port: server.address().port, path: "/bridge" });
  const closed = new Promise((r) => c.on("close", r));
  c.on("open", () => c.send('{"type":"hello"}'));
  c.on("message", (t) => received.push(t));
  c.on("error", (e) => assert.fail(e));
  c.connect();
  await closed;
  server.close();
  assert.deepStrictEqual(received.map((t) => t.length), [5, 300, 70000, 9]);
  assert.strictEqual(received[3], "frag-ment");
});

test("handshake with wrong Sec-WebSocket-Accept is rejected", async () => {
  const server = await startServer(() => {}, { badAccept: true });
  const c = new WsClient({ port: server.address().port, path: "/bridge" });
  const err = await new Promise((resolve) => {
    c.on("error", resolve);
    c.on("open", () => resolve(null));
    c.connect();
  });
  server.close();
  assert.ok(err instanceof Error);
  assert.match(err.message, /handshake rejected/);
});

test("connection refused surfaces as error then close", async () => {
  const probe = net.createServer();
  await new Promise((r) => probe.listen(0, "127.0.0.1", r));
  const port = probe.address().port;
  await new Promise((r) => probe.close(r));
  const c = new WsClient({ port });
  const events = [];
  c.on("error", () => events.push("error"));
  const closed = new Promise((r) => c.on("close", () => { events.push("close"); r(); }));
  c.connect();
  await closed;
  assert.deepStrictEqual(events, ["error", "close"]);
});
