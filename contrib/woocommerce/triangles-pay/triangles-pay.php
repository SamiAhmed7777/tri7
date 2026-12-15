<?php
/**
 * Plugin Name: Triangles Pay for WooCommerce
 * Description: Mainnet TRI invoices with a merchant rate and manual payment verification.
 * Version: 0.1.0
 * Requires PHP: 8.1
 * Requires Plugins: woocommerce
 * License: GPL-3.0-or-later
 */
namespace Triangles\Merchant;

defined('ABSPATH') || exit;
require_once __DIR__ . '/Payments.php';

register_activation_hook(__FILE__, static function () {
    global $wpdb;
    require_once ABSPATH . 'wp-admin/includes/upgrade.php';
    $table = $wpdb->prefix . 'tri_invoices';
    dbDelta("CREATE TABLE $table (
        order_id bigint(20) unsigned NOT NULL,
        address varchar(34) NOT NULL,
        currency varchar(12) NOT NULL,
        total varchar(24) NOT NULL,
        rate varchar(24) NOT NULL,
        amount varchar(24) NOT NULL,
        PRIMARY KEY  (order_id),
        UNIQUE KEY address (address)
    ) " . $wpdb->get_charset_collate() . ';');
});

add_action('before_woocommerce_init', static function () {
    $features = \Automattic\WooCommerce\Utilities\FeaturesUtil::class;
    if (class_exists($features)) {
        $features::declare_compatibility('custom_order_tables', __FILE__, true);
        $features::declare_compatibility('cart_checkout_blocks', __FILE__, true);
    }
});

add_filter('woocommerce_payment_gateways', static function ($gateways) {
    require_once __DIR__ . '/Gateway.php';
    $gateways[] = Gateway::class;
    return $gateways;
});

add_action('woocommerce_blocks_loaded', static function () {
    require_once __DIR__ . '/Blocks.php';
    add_action('woocommerce_blocks_payment_method_type_registration', static function ($registry) {
        $registry->register(new Blocks());
    });
});

function invoice($order) {
    global $wpdb;
    return $wpdb->get_row($wpdb->prepare(
        "SELECT * FROM {$wpdb->prefix}tri_invoices WHERE order_id = %d", $order->get_id()
    ));
}

function matches_order($row, $order): bool {
    return $row && $row->currency === $order->get_currency() && $row->total === (string)$order->get_total('edit');
}

function instructions($order, $plain = false) {
    if (!$order || $order->get_payment_method() !== 'triangles' || !$order->has_status('on-hold')) {
        return;
    }
    $row = invoice($order);
    if (!matches_order($row, $order)) {
        echo esc_html('TRI invoice unavailable. Contact the store before sending payment.');
        return;
    }
    $text = "Send {$row->amount} TRI on the Triangles mainnet to {$row->address}. "
        . 'Pay only once. The store will verify payment manually.';
    if ($plain) {
        echo "\n" . esc_html($text) . "\n";
        return;
    }
    $uri = Payments::uri($row->address, $row->amount);
    echo '<p style="overflow-wrap:anywhere">' . esc_html($text) . '</p><p><a href="'
        . esc_attr($uri) . '">Open Triangles wallet</a></p>';
}

add_action('woocommerce_thankyou_triangles', static function ($id) {
    instructions(wc_get_order($id));
});
add_action('woocommerce_order_details_after_order_table', static function ($order) {
    if (!is_order_received_page()) {
        instructions($order);
    }
});
add_action('woocommerce_email_before_order_table', static function ($order, $admin, $plain) {
    if (!$admin) {
        instructions($order, $plain);
    }
}, 10, 3);
add_action('woocommerce_admin_order_data_after_billing_address', static function ($order) {
    if ($order->get_payment_method() === 'triangles' && ($row = invoice($order))) {
        echo '<p>' . esc_html("Check {$row->amount} TRI at {$row->address}. Original total {$row->total} {$row->currency}, rate {$row->rate} TRI per unit. Verify confirmations in your wallet before fulfillment.") . '</p>';
    }
});
