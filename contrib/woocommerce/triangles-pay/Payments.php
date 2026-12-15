<?php
declare(strict_types=1);

namespace Triangles\Merchant;

use InvalidArgumentException;

/** Mainnet TRI invoices. All amounts and rates are decimal strings. */
final class Payments {
    private const SCALE = 1000000;
    private const MAX = 2222222000000;

    public static function validAddress(string $address): bool {
        if (strlen($address) !== 34 || $address[0] !== 'T') {
            return false;
        }
        $bytes = array_fill(0, 25, 0);
        foreach (str_split($address) as $digit) {
            $carry = strpos('123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz', $digit);
            if ($carry === false) {
                return false;
            }
            for ($i = 24; $i >= 0; --$i) {
                $carry += 58 * $bytes[$i];
                $bytes[$i] = $carry % 256;
                $carry = intdiv($carry, 256);
            }
            if ($carry) {
                return false;
            }
        }
        $raw = pack('C*', ...$bytes);
        $digest = hash('sha256', hash('sha256', substr($raw, 0, 21), true), true);
        return $bytes[0] === 65 && substr($raw, 21) === substr($digest, 0, 4);
    }

    private static function scaled(string $decimal): int {
        if (PHP_INT_SIZE < 8 || !preg_match('/\A([0-9]{1,10})(?:\.([0-9]{1,6}))?\z/', $decimal, $m)) {
            throw new InvalidArgumentException('Expected up to ten whole and six fractional digits on 64-bit PHP.');
        }
        $value = (int)$m[1] * self::SCALE + (int)str_pad($m[2] ?? '', 6, '0');
        if (!$value) {
            throw new InvalidArgumentException('Amount must be positive.');
        }
        return $value;
    }

    /** Multiply by TRI per store currency unit. Round up once to a micro-TRI. */
    public static function quote(string $total, string $rate): string {
        $a = self::scaled($total);
        $b = self::scaled($rate);
        if ($a > intdiv(self::MAX * self::SCALE, $b)) {
            throw new InvalidArgumentException('Quote exceeds the TRI amount limit.');
        }
        $units = intdiv($a * $b + self::SCALE - 1, self::SCALE);
        return sprintf('%d.%06d', intdiv($units, self::SCALE), $units % self::SCALE);
    }

    public static function uri(string $address, string $amount): string {
        if (!self::validAddress($address)) {
            throw new InvalidArgumentException('Expected a mainnet TRI P2PKH address.');
        }
        return 'Triangles:' . $address . '?amount=' . self::quote($amount, '1');
    }
}
