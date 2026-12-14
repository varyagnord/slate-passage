ALTER TABLE cloudpayments_refund_requests ADD COLUMN operator_reason text
 CHECK (char_length(btrim(operator_reason)) BETWEEN 4 AND 300);
CREATE INDEX refund_order_history ON cloudpayments_refund_requests(order_id,created_at DESC);
CREATE INDEX refund_recent_payments ON orders(paid_at DESC,id)
 WHERE provider='cloudpayments' AND paid_at IS NOT NULL;
