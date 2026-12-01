CREATE TABLE storefront_category_settings (
    id TINYINT PRIMARY KEY CHECK (id = 1),
    shortcuts JSON NULL
) ENGINE=InnoDB;

INSERT INTO storefront_category_settings(id) VALUES (1);

SET SESSION system_versioning_alter_history = KEEP;
ALTER TABLE checkouts ADD INDEX IF NOT EXISTS checkout_payment_date (payment,created_at,id);
SET SESSION system_versioning_alter_history = ERROR;
