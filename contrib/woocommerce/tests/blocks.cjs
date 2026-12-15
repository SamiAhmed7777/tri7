const assert = require('node:assert/strict');
const vm = require('node:vm');
const code = require('node:fs').readFileSync(__dirname + '/../triangles-pay/checkout.js', 'utf8');
for (const available of [true, false, undefined]) {
    let payment;
    const window = {
        wc: {
            wcSettings: { getSetting(key) {
                assert.equal(key, 'triangles_data');
                return { available, rate: '2.5', currency: 'USD' };
            } },
            wcBlocksRegistry: { registerPaymentMethod(method) { payment = method; } }
        },
        wp: { element: { createElement: (_, props, text) => text } }
    };
    vm.runInNewContext(code, {window});
    assert.equal(payment.name, 'triangles');
    assert.equal(payment.canMakePayment(), available === true);
    assert.match(payment.content, /2.5 TRI per USD/);
}
console.log('Blocks registration stub passed');
