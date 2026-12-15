# TRI merchant JavaScript SDK

Dependency-free ES module for creating manual TRI payment instructions in a
Node.js 20+ checkout or a modern browser with Web Crypto (HTTPS or localhost).
It follows the amount limits, address policy, and URI format of
[the WooCommerce merchant PHP SDK](../woocommerce/triangles-pay/Payments.php).

## Usage

Copy or import `payments.js` from this directory. The module is not published
to a package registry.

```js
import { quote, validAddress, uri } from './payments.js';

// Public test fixture only. Never send money to this example address.
const address = 'TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6';
if (!await validAddress(address)) throw new Error('Invalid receiving address');
const amount = quote('12.34', '2.5'); // 30.850000 TRI
const instructions = await uri(address, amount);
console.log(amount, instructions);
```

- `quote(total, rate)` accepts decimal strings and returns TRI to six
  decimal places. Express the rate as TRI per currency unit. It rounds up once
  to the smallest TRI unit and rejects amounts above 2,222,222 TRI.
- `validAddress(address)` checks the mainnet P2PKH version and Base58Check
  checksum, returning a promise of a boolean. A missing Web Crypto facility
  is an error rather than an unchecked success.
- `uri(address, amount)` validates the receiving address and returns a
  `Triangles:` URI with a canonical amount. Invalid addresses or amounts
  cause errors.

The helpers do not reserve addresses, obtain exchange rates, detect
transactions, authenticate an address owner, or confirm settlement. A merchant
must allocate a unique receiving address for each invoice and persist its
quoted amount. Verify payments manually. No use of `getreceivedbyaddress` is
made, and successful URI construction never implies payment.

## Tests

```sh
npm test
```

Tests use Node's built-in test runner and public synthetic address fixtures.
They require no wallet, external service or package installation.

An optional browser smoke test needs Playwright and Chromium as developer
tools. It serves only a disposable loopback page and blocks other requests.

```sh
npm install --no-save --package-lock=false playwright
npx playwright install chromium
node browser-smoke.cjs
```

To use an installed Chromium executable, set `TRI_TEST_CHROMIUM` to its path.
The SDK itself has no Playwright dependency.
