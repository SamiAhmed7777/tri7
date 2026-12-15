// Test against a fresh disposable WordPress site. See ../README.md.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

const php = process.env.TRI_TEST_PHP || 'php';
const script = fileURLToPath(new URL('./checkout-fixture.php', import.meta.url));
const run = (...args) => execFileSync(php, [script, ...args], {encoding: 'utf8'});
const root = 'http://127.0.0.1:8119/';
const [product, checkout, address] = JSON.parse(run('prepare'));
const browser = await chromium.launch({executablePath: process.env.TRI_TEST_CHROMIUM});
try {
    const page = await browser.newPage({serviceWorkers: 'block'});
    await page.route('**/*', route => route.request().url().startsWith(root)
        ? route.continue() : route.abort());
    await page.goto(root + '?add-to-cart=' + product);
    await page.goto(root + '?page_id=' + checkout);
    await page.getByText('Triangles (TRI)', {exact: true}).first().waitFor();
    await page.getByText('3 TRI per USD.', {exact: false}).first().waitFor();
    for (const [id, value] of Object.entries({
        email: 'test@example.invalid', 'billing-first_name': 'Sandy', 'billing-last_name': 'Test',
        'billing-address_1': '100 Example St', 'billing-city': 'Long Beach', 'billing-postcode': '90802'
    })) {
        await page.locator('#' + id).fill(value);
    }
    await page.locator('#billing-state').selectOption('CA');
    await page.getByRole('button', {name: 'Place Order'}).click();
    await page.waitForURL('**/order-received/**');
    const link = page.locator('a[href^="Triangles:"]');
    assert.equal(await link.getAttribute('href'), 'Triangles:' + address + '?amount=13.500000');
    assert.equal(await link.count(), 1);
} finally {
    await browser.close();
}

// Each worker loads the gateway and waits for the same start signal.
const ids = JSON.parse(run('orders'));
const children = ids.map(id => spawn(php, [script, 'worker', String(id)], {
    stdio: ['pipe', 'pipe', 'inherit'], timeout: 60000
}));
try {
    const ready = [];
    const finished = children.map((child, i) => {
        let output = '';
        ready.push(new Promise((resolve, reject) => {
            child.stdout.on('data', chunk => {
                output += chunk;
                if (output.startsWith('ready\n')) resolve();
            });
            child.once('close', () => reject(new Error('Worker exited before start')));
        }));
        return once(child, 'close').then(([code]) => {
            assert.equal(code, 0);
            return [ids[i], output.trim().split('\n').at(-1)];
        });
    });
    await Promise.all(ready);
    children.forEach(child => child.stdin.end('go\n'));
    const results = Object.fromEntries(await Promise.all(finished));
    console.log(run('verify', JSON.stringify(results)).trim());
} finally {
    for (const child of children) if (child.exitCode === null) child.kill();
}
