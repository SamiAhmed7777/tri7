<?php
// CLI companion to checkout.mjs. Only for a disposable loopback store.
declare(strict_types=1);

use function Triangles\Merchant\invoice;

if (PHP_SAPI !== 'cli' || !getenv('TRI_TEST_WP')) {
    exit(1);
}
$_SERVER['HTTP_HOST'] = '127.0.0.1:8119';
$_SERVER['SERVER_NAME'] = '127.0.0.1';
$_SERVER['SERVER_PORT'] = '8119';
$_SERVER['REQUEST_URI'] = '/';
$_SERVER['REQUEST_METHOD'] = 'GET';
require getenv('TRI_TEST_WP') . '/wp-load.php';

function ensure_tri(bool $condition, string $message): void {
    if (!$condition) {
        throw new RuntimeException($message);
    }
}

ensure_tri(defined('TRI_DISPOSABLE_STORE') && TRI_DISPOSABLE_STORE === true
    && defined('WP_HTTP_BLOCK_EXTERNAL') && WP_HTTP_BLOCK_EXTERNAL === true
    && home_url() === 'http://127.0.0.1:8119' && site_url() === home_url()
    && wp_get_environment_type() === 'local', 'Expected an isolated local test site');
add_filter('pre_wp_mail', '__return_true');

global $wpdb;
$table = $wpdb->prefix . 'tri_invoices';
$addresses = [
    'TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6', 'TBJZfB8YUHdo1iXSa1TRtoycL8rHAmiUPk',
    'TVV38ypCEuAZVcvbE3WFMgKcqdUxAzSnVr', 'TDrHzzu8pwHh1i4p2UwCFcQi3ktsBXpDDy',
    'TTnL9domAvoj5jbEdFdWegx3J9GpguXeKs', 'TSp4ApzLKoZ3SdHCHT6nTL6WP4Nhxdnpds',
];

switch ($argv[1]) {
    case 'prepare':
        ensure_tri((string)$wpdb->get_var("SELECT COUNT(*) FROM $table") === '0'
            && !$wpdb->last_error && !wc_get_orders(['limit'=>1]), 'Expected a fresh test database');
        $page = wc_get_page_id('checkout');
        ensure_tri($page > 0 && has_block('woocommerce/checkout', $page), 'Use the Checkout block');
        update_option('woocommerce_currency', 'USD');
        update_option('woocommerce_default_country', 'US:CA');
        update_option('woocommerce_enable_guest_checkout', 'yes');
        update_option('woocommerce_coming_soon', 'no');
        update_option('woocommerce_triangles_settings', [
            'enabled'=>'yes', 'currency'=>'USD', 'rate'=>'3', 'addresses'=>implode("\n", $addresses),
        ]);
        $product = new WC_Product_Simple();
        $product->set_name('TRI test product');
        $product->set_virtual(true);
        $product->set_regular_price('4.50');
        $product->set_status('publish');
        $product->save();
        echo json_encode([$product->get_id(), $page, $addresses[0]]);
        break;

    case 'orders':
        $rows = $wpdb->get_results("SELECT * FROM $table");
        ensure_tri(count($rows) === 1 && $rows[0]->address === $addresses[0]
            && $rows[0]->amount === '13.500000', 'Unexpected browser invoice');
        $buyer = wc_get_order($rows[0]->order_id);
        ensure_tri($buyer->has_status('on-hold') && !$buyer->is_paid(), 'Browser order must await payment');
        $ids = [];
        for ($i = 0; $i < 8; $i++) {
            $order = wc_create_order();
            $order->set_payment_method('triangles');
            $order->set_total('4.50');
            $order->save();
            $ids[] = $order->get_id();
        }
        echo json_encode($ids);
        break;

    case 'worker':
        $gateway = WC()->payment_gateways()->payment_gateways()['triangles'];
        echo "ready\n";
        fflush(STDOUT);
        ensure_tri(fgets(STDIN) === "go\n", 'Worker cancelled');
        echo $gateway->process_payment((int)$argv[2])['result'];
        break;

    case 'verify':
        $results = json_decode($argv[2], true, 512, JSON_THROW_ON_ERROR);
        ensure_tri(count($results) === 8, 'Expected eight results');
        $used = [$addresses[0]];
        foreach ($results as $id => $result) {
            $order = wc_get_order($id);
            $row = invoice($order);
            ensure_tri(!$order->is_paid(), 'No test order may be paid');
            if ($result === 'success') {
                ensure_tri($order->has_status('on-hold') && $row && $row->amount === '13.500000',
                    'Missing reservation or incorrect amount');
                $used[] = $row->address;
            } else {
                ensure_tri($result === 'failure' && !$row && $order->has_status('pending'),
                    'Exhausted pool should leave the order pending without an invoice');
            }
        }
        sort($used);
        sort($addresses);
        ensure_tri($used === $addresses, 'Missing, duplicate or unexpected address');
        echo "Six unique reservations, three unassigned orders, no payment recorded.\n";
        break;

    default:
        throw new RuntimeException('Unknown fixture command');
}
