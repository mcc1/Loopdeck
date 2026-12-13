"use strict";
// Minimal RFC 6455 client over `net` (text frames only). It exists because a global WebSocket
// is only unflagged in Node 22+, which older VS Code extension hosts do not ship.
const net = require("net");
const crypto = require("crypto");
const { EventEmitter } = require("events");

const GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_MESSAGE = 1024 * 1024;

class WsClient extends EventEmitter {
  constructor({ host = "127.0.0.1", port, path = "/" }) {
    super();
    this.host = host;
    this.port = port;
    this.path = path;
    this.socket = null;
    this.open = false;
    this.buf = Buffer.alloc(0);
    this.fragments = [];
    this.closedEmitted = false;
  }

  connect() {
    const key = crypto.randomBytes(16).toString("base64");
    const expected = crypto.createHash("sha1").update(key + GUID).digest("base64");
    const socket = net.connect({ host: this.host, port: this.port });
    this.socket = socket;
    let header = Buffer.alloc(0);
    let upgraded = false;
    socket.setNoDelay(true);
    socket.on("connect", () => {
      socket.write(
        `GET ${this.path} HTTP/1.1\r\nHost: ${this.host}:${this.port}\r\nUpgrade: websocket\r\n` +
          `Connection: Upgrade\r\nSec-WebSocket-Key: ${key}\r\nSec-WebSocket-Version: 13\r\n\r\n`
      );
    });
    socket.on("data", (chunk) => {
      if (upgraded) {
        this._onData(chunk);
        return;
      }
      header = Buffer.concat([header, chunk]);
      const end = header.indexOf("\r\n\r\n");
      if (end < 0) {
        if (header.length > 16384) this._fail(new Error("handshake response too large"));
        return;
      }
      const head = header.slice(0, end).toString("latin1");
      const rest = header.slice(end + 4);
      const lines = head.split("\r\n");
      const accept = lines.find((l) => /^sec-websocket-accept:/i.test(l));
      if (!/^HTTP\/1\.1 101/.test(lines[0]) || !accept || accept.split(":")[1].trim() !== expected) {
        this._fail(new Error(`websocket handshake rejected: ${lines[0]}`));
        return;
      }
      upgraded = true;
      this.open = true;
      this.emit("open");
      if (rest.length) this._onData(rest);
    });
    socket.on("error", (err) => this._fail(err));
    socket.on("close", () => this._emitClose());
  }

  _fail(err) {
    this.emit("error", err);
    if (this.socket) this.socket.destroy();
    this._emitClose();
  }

  _emitClose() {
    if (this.closedEmitted) return;
    this.closedEmitted = true;
    this.open = false;
    this.emit("close");
  }

  _onData(chunk) {
    this.buf = Buffer.concat([this.buf, chunk]);
    for (;;) {
      if (this.buf.length < 2) return;
      const b0 = this.buf[0];
      const b1 = this.buf[1];
      const fin = (b0 & 0x80) !== 0;
      const opcode = b0 & 0x0f;
      const masked = (b1 & 0x80) !== 0;
      let len = b1 & 0x7f;
      let off = 2;
      if (len === 126) {
        if (this.buf.length < 4) return;
        len = this.buf.readUInt16BE(2);
        off = 4;
      } else if (len === 127) {
        if (this.buf.length < 10) return;
        const big = this.buf.readBigUInt64BE(2);
        if (big > BigInt(MAX_MESSAGE)) return this._fail(new Error("frame too large"));
        len = Number(big);
        off = 10;
      }
      if (len > MAX_MESSAGE) return this._fail(new Error("frame too large"));
      const maskLen = masked ? 4 : 0;
      if (this.buf.length < off + maskLen + len) return;
      let payload = Buffer.from(this.buf.subarray(off + maskLen, off + maskLen + len));
      if (masked) {
        const mask = this.buf.subarray(off, off + 4);
        for (let i = 0; i < payload.length; i++) payload[i] ^= mask[i & 3];
      }
      this.buf = this.buf.subarray(off + maskLen + len);
      this._onFrame(fin, opcode, payload);
    }
  }

  _onFrame(fin, opcode, payload) {
    if (opcode === 0x8) {
      if (this.open) this._write(0x8, payload.subarray(0, 2));
      this.open = false;
      if (this.socket) this.socket.end();
    } else if (opcode === 0x9) {
      this._write(0xa, payload);
    } else if (opcode === 0xa) {
      // pong: ignore
    } else if (opcode === 0x1 || opcode === 0x0 || opcode === 0x2) {
      if (opcode === 0x2) return; // binary frames are not used by the bridge
      this.fragments.push(payload);
      if (this.fragments.reduce((n, b) => n + b.length, 0) > MAX_MESSAGE) {
        return this._fail(new Error("message too large"));
      }
      if (fin) {
        const text = Buffer.concat(this.fragments).toString("utf8");
        this.fragments = [];
        this.emit("message", text);
      }
    }
  }

  _write(opcode, payload) {
    if (!this.socket || this.socket.destroyed) return false;
    const len = payload.length;
    let head;
    if (len < 126) {
      head = Buffer.from([0x80 | opcode, 0x80 | len]);
    } else if (len < 65536) {
      head = Buffer.alloc(4);
      head[0] = 0x80 | opcode;
      head[1] = 0x80 | 126;
      head.writeUInt16BE(len, 2);
    } else {
      head = Buffer.alloc(10);
      head[0] = 0x80 | opcode;
      head[1] = 0x80 | 127;
      head.writeBigUInt64BE(BigInt(len), 2);
    }
    const mask = crypto.randomBytes(4);
    const body = Buffer.from(payload);
    for (let i = 0; i < body.length; i++) body[i] ^= mask[i & 3];
    this.socket.write(Buffer.concat([head, mask, body]));
    return true;
  }

  send(text) {
    if (!this.open) return false;
    return this._write(0x1, Buffer.from(String(text), "utf8"));
  }

  close() {
    if (this.open) {
      const code = Buffer.alloc(2);
      code.writeUInt16BE(1000, 0);
      this._write(0x8, code);
      this.open = false;
    }
    if (this.socket) this.socket.end();
  }
}

module.exports = { WsClient };
