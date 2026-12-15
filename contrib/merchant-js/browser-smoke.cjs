// Optional developer smoke test against a disposable loopback page.
const assert = require('node:assert/strict');
const http = require('node:http');
const fs = require('node:fs');
const path = require('node:path');
const { chromium } = require('playwright');

async function smoke() {
    const source = fs.readFileSync(path.join(__dirname, 'payments.js'));
    const server = http.createServer((req, res) => {
        if (req.url === '/payments.js') {
            res.writeHead(200, {'Content-Type': 'text/javascript'});
            res.end(source);
        } else if (req.url === '/') {
            res.writeHead(200, {'Content-Type': 'text/html'});
            res.end('<!doctype html><title>TRI SDK smoke test</title>');
        } else {
            res.writeHead(404).end();
        }
    });
    let browser;
    try {
        await new Promise((resolve, reject) => {
            server.once('error', reject);
            server.listen(0, '127.0.0.1', resolve);
        });
        const origin = 'http://127.0.0.1:' + server.address().port;
        browser = await chromium.launch({
            executablePath: process.env.TRI_TEST_CHROMIUM || undefined,
        });
        const page = await browser.newPage({ serviceWorkers: 'block' });
        await page.route('**/*', route => {
            return route.request().url().startsWith(origin + '/')
                ? route.continue() : route.abort();
        });
        await page.goto(origin + '/');
        const result = await page.evaluate(async () => {
            const { quote, validAddress, uri } = await import('/payments.js');
            const address = 'TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6';
            const amount = quote('4.50', '3');
            let rejected = false;
            try { await uri('invalid', amount); } catch { rejected = true; }
            return {
                amount,
                valid: await validAddress(address),
                invalid: await validAddress(address + '1'),
                uri: await uri(address, amount),
                rejected,
            };
        });
        assert.deepEqual(result, {
            amount: '13.500000',
            valid: true,
            invalid: false,
            uri: 'Triangles:TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6?amount=13.500000',
            rejected: true,
        });
        console.log('Chromium smoke test passed:', browser.version());
    } finally {
        try {
            if (browser) await browser.close();
        } finally {
            server.close();
        }
    }
}

smoke().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
