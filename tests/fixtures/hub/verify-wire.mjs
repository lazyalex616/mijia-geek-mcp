// Run from a checkout with the locked TypeScript dependencies installed:
// node tests/fixtures/hub/verify-wire.mjs
// --print emits the synthetic fixture for review and never overwrites it.
// Only the reference codec is loaded. No WebSocket, credentials or live state.
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { runInNewContext } from 'node:vm';
import zlib from 'node:zlib';
import ts from 'typescript';

const local = createRequire(import.meta.url);
const source = readFileSync(new URL('../../../src/core/gateway/client.ts', import.meta.url), 'utf8');
const end = source.indexOf('export const DEFAULT_CONNECT_TIMEOUT_MS');
assert(end > 0);
const { outputText } = ts.transpileModule(
    source.slice(0, end) + '\nexport { ECJPAKE, compress, DATA_TYPE };',
    { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, esModuleInterop: true } }
);

function reference(draws) {
    // Only this VM receives the public fixture's sequence, never Node's process-wide RNG.
    const randomBytes = size => {
        if (size === 16) return Buffer.alloc(size, 1);
        assert.equal(size, 32);
        assert(draws.length > 0);
        const bytes = Buffer.alloc(size);
        bytes[size - 1] = draws.shift();
        return bytes;
    };
    const exports = {};
    runInNewContext(outputText, {
        Buffer,
        exports,
        require(id) {
            if (id === 'crypto') return { ...crypto, randomBytes };
            if (id === 'zlib') return zlib;
            assert(['elliptic', 'bn.js'].includes(id), 'unexpected reference import');
            return local(id);
        }
    });
    return exports;
}

const { AESGCMCipher, compress, DATA_TYPE } = reference([]);
function handshake(input) {
    const client = new (reference([2, 3, 11, 13, 29]).ECJPAKE)(input, 'client');
    const server = new (reference([5, 7, 17, 19, 31]).ECJPAKE)(input, 'server');
    const first = client.writeRoundOne();
    const peerFirst = server.writeRoundOne();
    client.readRoundOne(peerFirst);
    server.readRoundOne(first);
    const second = client.writeRoundTwo();
    const peerSecond = server.writeRoundTwo();
    // The reference client skips the server's three-byte group prefix.
    // This explicitly exercises the profile required by the Rust adapter.
    const prefixed = Buffer.concat([Buffer.from([3, 0, 22]), peerSecond]);
    const material = client.readRoundTwo(prefixed);
    assert.deepEqual(material, server.readRoundTwo(second));
    return { first, peerFirst, second, peerSecond, prefixed, material };
}

const hex = bytes => bytes.toString('hex');
const sha = bytes => crypto.createHash('sha256').update(bytes).digest('hex');
const frame = (kind, body) => hex(Buffer.concat([Buffer.of(kind), body]));
const cipher = bytes => new AESGCMCipher(bytes.subarray(0, 16), bytes.subarray(16, 24));
const toy = handshake(String.fromCharCode(23));
const wire = handshake('0'.repeat(6));
const peer = Buffer.alloc(24, 0x5a);
const data = compress(Buffer.from('{"id":7,"result":[]}'));
const fixture = {
    toyDigests: [toy.first, toy.peerFirst, toy.second, toy.peerSecond, toy.material].map(sha),
    zeroKeyFrame: hex(cipher(Buffer.alloc(24)).encrypt(data)),
    offer: frame(DATA_TYPE.PROTOCOL_LIST, Buffer.from('["passcode"]')),
    selected: frame(DATA_TYPE.SELECTED_PROTOCOL, Buffer.from('{"protocol":"passcode"}')),
    clientFirst: frame(DATA_TYPE.ECJPAKE_ROUND_ONE, wire.first),
    serverFirst: frame(DATA_TYPE.ECJPAKE_ROUND_ONE, wire.peerFirst),
    clientSecond: frame(DATA_TYPE.ECJPAKE_ROUND_TWO, wire.second),
    serverSecond: frame(DATA_TYPE.ECJPAKE_ROUND_TWO, wire.prefixed),
    serverExchange: frame(DATA_TYPE.SESSION_KEY_EXCHANGE, cipher(wire.material).encrypt(peer)),
    serverData: frame(DATA_TYPE.DATA, cipher(peer).encrypt(data)),
    rejected: frame(DATA_TYPE.ERROR, Buffer.alloc(0))
};
if (process.argv[2] === '--print') {
    console.log(JSON.stringify(fixture, null, 2));
} else {
    assert.deepEqual(fixture, JSON.parse(readFileSync(new URL('wire.json', import.meta.url), 'utf8')));
    console.log('Synthetic wire frames match the TypeScript reference, Node crypto and raw DEFLATE.');
}
