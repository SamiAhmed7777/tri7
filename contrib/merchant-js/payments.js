// Mainnet TRI merchant helpers. No network access, wallet keys or settlement.
const SCALE = 1_000_000n;
const MAX_UNITS = 2_222_222n * SCALE;
const ALPHABET = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';

function scaled(decimal) {
    if (typeof decimal !== 'string') {
        throw new TypeError('Expected a decimal string.');
    }
    const match = /^([0-9]{1,10})(?:\.([0-9]{1,6}))?$/.exec(decimal);
    if (!match || match[0] !== decimal) {
        throw new RangeError('Expected up to ten whole and six fractional digits.');
    }
    const value = BigInt(match[1]) * SCALE + BigInt((match[2] ?? '').padEnd(6, '0'));
    if (value === 0n) {
        throw new RangeError('Amount must be positive.');
    }
    return value;
}

/** Calculate a quote in TRI from a total and TRI per store currency unit. */
export function quote(total, rate) {
    const product = scaled(total) * scaled(rate);
    const units = (product + SCALE - 1n) / SCALE;
    if (units > MAX_UNITS) {
        throw new RangeError('Quote exceeds the TRI amount limit.');
    }
    return (units / SCALE).toString() + '.' + (units % SCALE).toString().padStart(6, '0');
}

/** Validate the same mainnet P2PKH address format as the merchant PHP SDK. */
export async function validAddress(address) {
    if (typeof address !== 'string' || address.length !== 34 || address[0] !== 'T') {
        return false;
    }
    // Decode into exactly 25 bytes (version + HASH160 + checksum).
    let value = 0n;
    for (const digit of address) {
        const index = ALPHABET.indexOf(digit);
        if (index < 0) return false;
        value = value * 58n + BigInt(index);
    }
    const decoded = new Uint8Array(25);
    for (let i = decoded.length - 1; i >= 0; i--) {
        decoded[i] = Number(value & 255n);
        value >>= 8n;
    }
    if (value !== 0n || decoded[0] !== 65) return false;

    // Node 20+ and browser secure contexts provide Web Crypto.
    const subtle = globalThis.crypto?.subtle;
    if (!subtle) {
        throw new Error('Web Crypto is required for address checksum validation.');
    }
    const first = await subtle.digest('SHA-256', decoded.subarray(0, 21));
    const digest = new Uint8Array(await subtle.digest('SHA-256', first));
    for (let i = 0; i < 4; i++) {
        if (decoded[21 + i] !== digest[i]) return false;
    }
    return true;
}

/** Format manual payment instructions using the original wallet's URI scheme. */
export async function uri(address, amount) {
    if (!await validAddress(address)) {
        throw new RangeError('Expected a mainnet TRI P2PKH address.');
    }
    return 'Triangles:' + address + '?amount=' + quote(amount, '1');
}
