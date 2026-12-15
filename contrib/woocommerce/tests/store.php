<?php
// Run only in a new, disposable WordPress installation with WooCommerce and this plugin active.
use function Triangles\Merchant\invoice;
use function Triangles\Merchant\instructions;

if (!defined('TRI_DISPOSABLE_STORE') || TRI_DISPOSABLE_STORE !== true || !defined('WP_HTTP_BLOCK_EXTERNAL') || !WP_HTTP_BLOCK_EXTERNAL) {
    exit('Requires an isolated test store.');
}
function check_tri($condition, $message) {
    if (!$condition) {
        throw new RuntimeException($message);
    }
}
add_filter('pre_wp_mail', '__return_true');
global $wpdb;
check_tri(!$wpdb->get_var("SELECT COUNT(*) FROM {$wpdb->prefix}tri_invoices") && !$wpdb->last_error, 'Expected empty invoice table');
$gateway = WC()->payment_gateways()->payment_gateways()['triangles'];
$one = 'TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6';
$two = 'TBJZfB8YUHdo1iXSa1TRtoycL8rHAmiUPk';
$gateway->enabled = 'yes';
$gateway->settings = ['currency'=>get_woocommerce_currency(), 'addresses'=>"$one\n$two", 'rate'=>'2.5'];
check_tri($gateway->is_available(), 'Gateway missing');
function new_tri_order($gateway) {
    $order = wc_create_order();
    $order->set_total('12.34');
    $order->set_payment_method($gateway);
    $order->save();
    return $order;
}
$a = new_tri_order($gateway);
$b = new_tri_order($gateway);
$c = new_tri_order($gateway);
$pay = static fn($o) => $gateway->process_payment($o->get_id())['result'];
check_tri($pay($a)==='success','First checkout');
$a = wc_get_order($a->get_id());
check_tri($a->has_status('on-hold') && !$a->is_paid(), 'Must remain unpaid');
check_tri(invoice($a)->address===$one && invoice($a)->amount==='30.850000','Quote');
ob_start();
do_action('woocommerce_order_details_after_order_table',$a);
$html = ob_get_clean();
check_tri(str_contains($html,"Triangles:$one?amount=30.850000"),'Wallet link');
ob_start();
do_action('woocommerce_email_before_order_table',$a,false,true,null);
check_tri(str_contains(ob_get_clean(),$one),'Plain email');
$gateway->settings['rate']='3';
check_tri($pay($a)==='success' && invoice($a)->amount==='30.850000','Retry preserves quote');
check_tri($pay($b)==='success' && invoice($b)->address===$two && invoice($b)->amount==='37.020000','Different address');
check_tri(!$gateway->is_available() && $pay($c)==='failure' && !invoice($c),'Pool exhaustion');
$b = wc_get_order($b->get_id());
$b->update_status('cancelled');
check_tri($pay($c)==='failure' && $pay($b)==='failure', 'Cancelled address retained');
$a->set_total('22');
$a->save();
check_tri($pay($a)==='failure','Changed total');
$a->update_status('processing');
ob_start();
instructions($a);
check_tri(ob_get_clean()==='' && $pay($a)==='failure','No duplicate payment request');
check_tri(class_exists(Triangles\Merchant\Blocks::class),'Blocks registration');
echo "WooCommerce order tests passed\n";

// Exercise the same server endpoint as Checkout Blocks with a virtual item.
$third = 'TVV38ypCEuAZVcvbE3WFMgKcqdUxAzSnVr';
$gateway->settings['addresses'] .= "\n$third";
$gateway->settings['enabled'] = 'yes';
update_option('woocommerce_triangles_settings', $gateway->settings);
if (!WC()->cart) {
    wc_load_cart();
}
$product = new WC_Product_Simple();
$product->set_name('TRI test download');
$product->set_virtual(true);
$product->set_regular_price('4.50');
$product->set_status('publish');
$product->save();
check_tri(WC()->cart->add_to_cart($product->get_id()), 'Test cart');
WC()->cart->calculate_totals();
wc_clear_notices();
$request = new WP_REST_Request('POST', '/wc/store/v1/checkout');
$request->set_header('Nonce', wp_create_nonce('wc_store_api'));
$request->set_header('Content-Type', 'application/json');
$request->set_body(wp_json_encode([
    'billing_address' => [
        'first_name'=>'Test', 'last_name'=>'Shopper', 'country'=>'US',
        'address_1'=>'100 Example St', 'city'=>'Long Beach', 'state'=>'CA',
        'postcode'=>'90802', 'email'=>'shopper@example.invalid', 'phone'=>'5625550100',
    ],
    'payment_method'=>'triangles',
]));
$response = rest_do_request($request);
$data = $response->get_data();
check_tri(($data['payment_result']['payment_status'] ?? '') === 'success',
    'Store API checkout ' . ($data['message'] ?? (string)$response->get_status()));
$checkout = wc_get_order($data['order_id']);
check_tri($checkout->has_status('on-hold') && invoice($checkout)->address===$third
    && invoice($checkout)->amount==='13.500000', 'Store API invoice');
ob_start();
do_action('woocommerce_thankyou_triangles', $checkout->get_id());
check_tri(str_contains(ob_get_clean(), "Triangles:$third?amount=13.500000"), 'Order confirmation link');
echo "Store API checkout passed\n";
