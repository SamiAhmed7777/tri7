# Triangles Pay for WooCommerce 0.1.0

Staging preview for a single WordPress site with WooCommerce and 64-bit PHP 8.1 or later. Classic checkout and Checkout Blocks are supported. The merchant sets the price and verifies each payment. No wallet connection, automatic settlement, exchange, refunds, subscription payments or exchange-rate feed is included.

## Setup

1. In a disposable staging site, activate WooCommerce. Upload the plugin ZIP under Plugins → Add New Plugin → Upload Plugin. Activate on this site only. Activation creates the prefixed tri_invoices table.
2. In a backed-up TRI wallet you control, generate fresh mainnet receiving addresses. Confirm you can reproduce those addresses from your backup. Dedicate them exclusively to this store. Use separate pools on staging and production. Do not use the public test addresses in the developer kit.
3. In WooCommerce → Settings → Payments → Triangles (TRI), enter the store currency code and how many TRI buy one unit of that currency. For example, a fictional rate of 3 and a total of 4.50 produce 13.500000 TRI. Enter one public address per line. Never enter private keys, seed words, or node credentials. Enable and save.
4. Keep the order confirmation page's Additional Information block and the customer on-hold email enabled. Try a guest checkout without sending money. Check the address, amount, email and order note. The wallet link requires a registered Triangles URI handler. Customers can also copy the address and amount.
5. Check each payment in a synchronized wallet. Verify the network, assigned address, full amount, transaction ID and confirmations under your store's policy. Record the transaction ID in a private order note and change the status to Processing or Completed only after verification. Resolve any underpayment, overpayment, duplicate, late payment or refund manually.

## Operations

- Review the manual rate regularly. Quotes are calculated when the order is placed, rounded up once to six decimals and retained indefinitely. There is no expiry. Tell customers how long you honor quotes. Avoid changing rates during active checkouts.
- Every submitted order permanently reserves one address, including cancellations. Review the pool frequently and append fresh addresses before it runs out. Unpaid orders can exhaust the pool and reserve stock. Monitor both. Do not reuse addresses across websites or wallets.
- Back up the invoice table with orders. Deactivating or removing the plugin leaves invoice history in place. After restoring an older database, replace the entire unused pool with fresh addresses before resuming. Never allow a cloned site to reuse the same pool.
- Changing an order total after checkout invalidates the displayed instructions. Contact the buyer and reconcile the original invoice first. Previously sent emails cannot be recalled.
- Test with your actual theme, checkout, emails, MySQL or MariaDB and wallet before live use. No funds were transferred in automated testing.
