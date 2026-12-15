<?php
namespace Triangles\Merchant;

defined('ABSPATH') || exit;

final class Blocks extends \Automattic\WooCommerce\Blocks\Payments\Integrations\AbstractPaymentMethodType {
    protected $name = 'triangles';

    public function initialize() {
        $this->settings = get_option('woocommerce_triangles_settings', []);
    }

    public function is_active() {
        return $this->get_setting('enabled') === 'yes';
    }

    public function get_payment_method_script_handles() {
        wp_register_script('triangles-checkout', plugins_url('checkout.js', __FILE__),
            ['wc-blocks-registry', 'wc-settings', 'wp-element'], '0.1.0', true);
        return ['triangles-checkout'];
    }

    public function get_payment_method_data() {
        $gateway = WC()->payment_gateways()->payment_gateways()['triangles'] ?? null;
        return [
            'available' => $gateway && $gateway->is_available(),
            'rate' => $this->get_setting('rate'),
            'currency' => $this->get_setting('currency'),
        ];
    }
}
