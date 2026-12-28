ALTER TABLE variants
    ADD INDEX IF NOT EXISTS variant_product_enabled_stock_price (product_id,enabled,stock,price);
