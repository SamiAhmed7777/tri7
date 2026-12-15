<?php
namespace Triangles\Merchant;

defined('ABSPATH') || exit;

final class Gateway extends \WC_Payment_Gateway {
    public function __construct() {
        $this->id = 'triangles';
        $this->method_title = $this->title = 'Triangles (TRI)';
        $this->method_description = 'Manual verification. Use a dedicated pool of fresh public addresses. Each order permanently consumes one.';
        $this->description = 'Pay in TRI after placing your order. The store verifies payment manually.';
        $this->supports = ['products'];
        $this->form_fields = [
            'enabled' => ['title' => 'Enable TRI payments', 'type' => 'checkbox', 'default' => 'no'],
            'currency' => ['title' => 'Store currency code', 'type' => 'text', 'default' => get_option('woocommerce_currency')],
            'rate' => ['title' => 'TRI per unit of store currency', 'type' => 'text',
                'description' => 'Set and maintain this rate manually. Up to six decimal places. Existing invoices keep their rate.'],
            'addresses' => ['title' => 'Unused TRI receiving addresses', 'type' => 'textarea',
                'description' => 'One new mainnet public address per line. Never enter a seed or private key. Never share the pool with another store.'],
        ];
        $this->init_settings();
        $this->enabled = $this->get_option('enabled', 'no');
        add_action('woocommerce_update_options_payment_gateways_' . $this->id, [$this, 'process_admin_options']);
    }

    public function validate_addresses_field($key, $value) {
        $addresses = array_unique(preg_split('/\s+/', trim((string)$value), -1, PREG_SPLIT_NO_EMPTY));
        foreach ($addresses as $address) {
            if (!Payments::validAddress($address)) {
                throw new \Exception('Address list rejected. Use only valid mainnet TRI receiving addresses.');
            }
        }
        return implode("\n", $addresses);
    }

    public function validate_rate_field($key, $value) {
        $value = trim((string)$value);
        if ($value !== '') {
            Payments::quote('1', $value);
        }
        return $value;
    }

    private function unused(): array {
        global $wpdb;
        $pool = explode("\n", $this->validate_addresses_field('addresses', $this->get_option('addresses')));
        if (!$pool[0]) {
            return [];
        }
        $available = [];
        foreach (array_chunk($pool, 100) as $chunk) {
            $slots = implode(',', array_fill(0, count($chunk), '%s'));
            $used = $wpdb->get_col($wpdb->prepare(
                "SELECT address FROM {$wpdb->prefix}tri_invoices WHERE address IN ($slots)", $chunk
            ));
            if ($wpdb->last_error) {
                throw new \RuntimeException('Invoice table unavailable.');
            }
            $available = array_merge($available, array_diff($chunk, $used));
        }
        return $available;
    }

    public function is_available() {
        if (!parent::is_available() || $this->get_option('currency') !== get_woocommerce_currency()) {
            return false;
        }
        try {
            Payments::quote('1', $this->get_option('rate'));
            return (bool)$this->unused();
        } catch (\Exception $error) {
            return false;
        }
    }

    public function payment_fields() {
        parent::payment_fields();
        echo '<p>' . esc_html($this->get_option('rate') . ' TRI per ' . $this->get_option('currency')) . '</p>';
    }

    private function reserve($order) {
        global $wpdb;
        $row = invoice($order);
        if ($row) {
            return $row;
        }
        $total = (string)$order->get_total('edit');
        $rate = $this->get_option('rate');
        $amount = Payments::quote($total, $rate);
        foreach ($this->unused() as $address) {
            // Unique address and order indexes arbitrate simultaneous checkouts.
            // Never replace or recycle an existing reservation.
            $prior = $wpdb->suppress_errors();
            try {
                $wpdb->insert($wpdb->prefix . 'tri_invoices', [
                    'order_id' => $order->get_id(), 'address' => $address,
                    'currency' => $order->get_currency(), 'total' => $total,
                    'rate' => $rate, 'amount' => $amount,
                ]);
            } finally {
                $wpdb->suppress_errors($prior);
            }
            $row = invoice($order);
            if ($row) {
                return $row;
            }
        }
        return null;
    }

    public function process_payment($order_id) {
        $order = wc_get_order($order_id);
        try {
            if (!$order || $this->enabled !== 'yes' || $order->get_payment_method() !== $this->id
                || !$order->has_status(['pending', 'failed', 'on-hold'])
                || $order->get_currency() !== $this->get_option('currency')
                || !matches_order($this->reserve($order), $order)) {
                throw new \RuntimeException('Cannot invoice order.');
            }
            if (!$order->has_status('on-hold') && !$order->update_status('on-hold', 'Awaiting manual TRI verification.')) {
                throw new \RuntimeException('Cannot hold order.');
            }
        } catch (\Exception $error) {
            wc_add_notice('TRI payment unavailable. Do not send funds. Contact the store or choose another method.', 'error');
            return ['result' => 'failure'];
        }
        if (WC()->cart && $order->has_cart_hash(WC()->cart->get_cart_hash())) {
            WC()->cart->empty_cart();
        }
        return ['result' => 'success', 'redirect' => $this->get_return_url($order)];
    }
}
