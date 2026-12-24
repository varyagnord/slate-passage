<?php
declare(strict_types=1);

namespace MiroOpenCart;

/**
 * Verify a Standard Webhooks event. Read the body once from php://input.
 * Use event['id'] as a UNIQUE key in the same transaction that issues the license.
 * Test events never represent purchases. Return 204 for a successfully handled event.
 */
final class Webhook
{
    public static function verify(array $server, string $body, string $secret, ?int $now = null): array
    {
        $id = (string) ($server['HTTP_WEBHOOK_ID'] ?? '');
        $time = (string) ($server['HTTP_WEBHOOK_TIMESTAMP'] ?? '');
        $signatures = (string) ($server['HTTP_WEBHOOK_SIGNATURE'] ?? '');
        if (strlen($body) > 65536 || strlen($signatures) > 1024
            || !preg_match('/\A[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\z/D', $id)
            || !preg_match('/\A[0-9]{1,12}\z/D', $time)
            || abs(($now ?? time()) - (int) $time) > 300) {
            throw new \RuntimeException('Invalid webhook headers');
        }
        $key = strpos($secret, 'whsec_') === 0 ? base64_decode(substr($secret, 6), true) : false;
        if ($key === false || strlen($key) !== 32) {
            throw new \InvalidArgumentException('Invalid signing secret');
        }
        $expected = 'v1,' . base64_encode(hash_hmac('sha256', $id . '.' . $time . '.' . $body, $key, true));
        $verified = false;
        foreach (explode(' ', $signatures) as $signature) {
            $verified = hash_equals($expected, $signature) || $verified;
        }
        if (!$verified) {
            throw new \RuntimeException('Invalid webhook signature');
        }
        $event = json_decode($body, true, 32, JSON_THROW_ON_ERROR);
        if (!is_array($event) || ($event['id'] ?? null) !== $id || ($event['version'] ?? null) !== 1
            || !is_bool($event['test'] ?? null) || !is_array($event['data'] ?? null)
            || !in_array($event['type'] ?? null, [
                'order.paid', 'order.refunded', 'webhook.test',
                'subscription.activated', 'subscription.renewed',
                'subscription.paused', 'subscription.resumed',
                'subscription.canceled', 'subscription.auto_renew_disabled',
                'subscription.payment_failed', 'subscription.expired',
                'subscription.refunded',
            ], true)) {
            throw new \RuntimeException('Invalid event');
        }
        return $event;
    }

    /** Return this JSON as application/json on order.paid to send a private message. */
    public static function message(string $message): string
    {
        return json_encode(['message' => $message], JSON_UNESCAPED_UNICODE | JSON_THROW_ON_ERROR);
    }
}
