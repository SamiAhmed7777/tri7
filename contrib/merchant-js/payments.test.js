import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { test } from 'node:test';
import { quote, validAddress, uri } from './payments.js';

// Published C++/Rust test vectors, never merchant receiving addresses.
const CURRENT = 'TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6';
const LEGACY = 'TDrHzzu8pwHh1i4p2UwCFcQi3ktsBXpDDy';
const ALPHABET = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';

function encodedAddress(version, payload) {
    // Independent Base58Check fixture construction using Node crypto.
    const body = Buffer.concat([Buffer.of(version), payload]);
    const sha = bytes => createHash('sha256').update(bytes).digest();
    const bytes = Buffer.concat([body, sha(sha(body)).subarray(0, 4)]);
    let n = BigInt('0x' + bytes.toString('hex'));
    let out = '';
    while (n > 0n) {
        out = ALPHABET[Number(n % 58n)] + out;
        n /= 58n;
    }
    for (const byte of bytes) {
        if (byte !== 0) break;
        out = '1' + out;
    }
    return out;
}

test('matches the existing PHP merchant quote vectors', () => {
    for (const [total, rate, expected] of [
        ['12.34', '2.5', '30.850000'],
        ['0.01', '0.000001', '0.000001'],
        ['0.333333', '3', '0.999999'],
        ['2222222', '1', '2222222.000000'],
        ['9999999999', '0.000001', '9999.999999'],
        ['0001.1', '1.2', '1.320000'],
        ['0.000001', '0.000001', '0.000001'],
    ]) {
        assert.equal(quote(total, rate), expected, total + ' at ' + rate);
    }
});

test('rejects both invalid totals and rates', () => {
    for (const bad of [
        '', '0', '0.000000', '-1', '+1', '1e2', '1,50', '1.0000001',
        '12345678901', '.5', '1.', ' 1', '1 ', '1\n', 'NaN',
        '１', 1.5, 1n, null, {}, undefined
    ]) {
        assert.throws(() => quote(bad, '1'));
        assert.throws(() => quote('1', bad));
    }
});

test('rounds upward only once and rejects quotes above the amount limit', () => {
    assert.equal(quote('1.000001', '1.000001'), '1.000003');
    assert.equal(quote('2222222.000000', '1.0'), '2222222.000000');
    for (const pair of [
        ['2222222.000001', '1'],
        ['2222222', '1.000001'],
        ['9999999999.999999', '9999999999.999999']
    ]) {
        assert.throws(() => quote(...pair), RangeError);
    }
});

test('accepts both public recovery fixture addresses', async () => {
    assert.equal(await validAddress(CURRENT), true);
    assert.equal(await validAddress(LEGACY), true);
});

test('rejects wrong versions, checksums, lengths and non-address input', async () => {
    for (const bad of [
        '', CURRENT + '1', CURRENT.slice(0, -1), CURRENT.slice(0, -1) + '7',
        '1BoatSLRHtKNngkdXEeobR76b53LETtpyT', CURRENT + '\n',
        ' ' + CURRENT, CURRENT.replace('W', '0'), null, 123, {},
        ...[0, 28, 64, 66, 111, 196].map(v => encodedAddress(v, Buffer.alloc(20, 0x42)))
    ]) {
        assert.equal(await validAddress(bad), false, String(bad));
    }
});

test('agrees with independent Base58Check encoding for generated public payloads', async () => {
    for (let i = 0; i < 64; i++) {
        const payload = createHash('sha256').update('tri-merchant-test-' + i).digest().subarray(0, 20);
        const address = encodedAddress(65, payload);
        assert.equal(await validAddress(address), true);
        // Change the final character but retain the Base58 alphabet.
        const lastIndex = ALPHABET.indexOf(address.at(-1));
        const mutated = address.slice(0, -1) + ALPHABET[(lastIndex + 1) % 58];
        assert.equal(await validAddress(mutated), false);
    }
});

test('formats canonical six-decimal URIs and refuses invalid invoices', async () => {
    assert.equal(await uri(CURRENT, '1.2'), 'Triangles:' + CURRENT + '?amount=1.200000');
    assert.equal(await uri(LEGACY, '0.000001'), 'Triangles:' + LEGACY + '?amount=0.000001');
    await assert.rejects(uri(CURRENT, '0'), RangeError);
    await assert.rejects(uri(CURRENT, '1&label=unexpected'), RangeError);
    await assert.rejects(uri('not-an-address', '1'), RangeError);
});

test('fails closed if Web Crypto is unavailable', async () => {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, 'crypto');
    Object.defineProperty(globalThis, 'crypto', { value: undefined, configurable: true });
    try {
        await assert.rejects(validAddress(CURRENT), /Web Crypto/);
        await assert.rejects(uri(CURRENT, '1'), /Web Crypto/);
    } finally {
        if (descriptor) Object.defineProperty(globalThis, 'crypto', descriptor);
        else delete globalThis.crypto;
    }
});
