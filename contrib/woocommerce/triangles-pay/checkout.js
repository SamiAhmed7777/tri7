(() => {
    const config = window.wc.wcSettings.getSetting('triangles_data', {});
    const label = 'Triangles (TRI)';
    const details = window.wp.element.createElement('p', null,
        config.rate + ' TRI per ' + config.currency +
        '. Payment details follow checkout. The store verifies payment manually.');
    window.wc.wcBlocksRegistry.registerPaymentMethod({
        name: 'triangles', label, ariaLabel: label,
        content: details, edit: details,
        canMakePayment: () => config.available === true,
        supports: { features: ['products'] }
    });
})();
