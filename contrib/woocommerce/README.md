# TRI merchant PHP SDK and WooCommerce gateway

The standalone SDK is in `triangles-pay/Payments.php`. It has no WordPress or Composer dependency. See the [merchant instructions](triangles-pay/README.md) for deployment, order handling and limitations.

```php
require_once __DIR__ . '/triangles-pay/Payments.php';
use Triangles\Merchant\Payments;

// Supply a fresh public address from your own wallet for each invoice.
$amount = Payments::quote('4.50', '3'); // 13.500000 TRI
$link = Payments::uri($receivingAddress, $amount);
```

Use decimal strings and 64-bit PHP 8.1+. Payments::validAddress checks mainnet version 65, length and Base58Check. It cannot verify ownership. The gateway reserves addresses in a table with unique keys for order ID and address. Direct SDK users must implement their own durable reservations. No payment is inferred from a balance or a customer-supplied transaction ID. TRI7's getreceivedbyaddress currently treats minconf as informational.

## Build and verification

Run from this directory.

```sh
php tests/test.php
node tests/blocks.cjs
zip -r triangles-pay.zip triangles-pay
```

The store integration test creates orders, changes plugin settings and adds a virtual product. Use a fresh, isolated WordPress installation with WooCommerce and this plugin active, empty invoice table, no outbound mail, WP_HTTP_BLOCK_EXTERNAL and TRI_DISPOSABLE_STORE set to true. In a disposable frontend request after loading wp-load.php, require tests/store.php from outside the web root. Reset the disposable database before repeating. Never run it on a merchant site.

Validated with PHP WebAssembly, WordPress 7.2, WooCommerce 11.3.2 and SQLite. The test exercises actual WooCommerce orders, duplicate submissions, exhaustion, cancellation, changed totals, email output and the Store API checkout endpoint. The JavaScript check uses a simulated Blocks registry. Full browser rendering, simultaneous requests on MySQL, live mail and on-chain settlement remain untested.

The order and quote model follows the MAZA SDK and MazaPay design. The PHP implementation is independent. Public test fixtures come from the TRI7 wallet tests. Never send funds to a test address.
