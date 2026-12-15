<?php
declare(strict_types=1);
require_once __DIR__.'/../triangles-pay/Payments.php';
use Triangles\Merchant\Payments;

function verify($condition, $message) {
    if (!$condition) {
        throw new RuntimeException($message);
    }
}
$address = 'TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6';
verify(Payments::validAddress($address), 'C++ current fixture');
verify(Payments::validAddress('TDrHzzu8pwHh1i4p2UwCFcQi3ktsBXpDDy'), 'Legacy fixture');
foreach (['', $address.'1', substr($address,0,-1).'7', '1BoatSLRHtKNngkdXEeobR76b53LETtpyT'] as $bad) {
    verify(!Payments::validAddress($bad), 'Invalid address accepted');
}
foreach ([['12.34','2.5','30.850000'],['0.01','0.000001','0.000001'],
          ['0.333333','3','0.999999'],['2222222','1','2222222.000000'],
          ['9999999999','0.000001','9999.999999']] as [$total,$rate,$result]) {
    verify(Payments::quote($total,$rate)===$result, 'Decimal calculation');
}
foreach (['0','-1','1e2','1,50','1.0000001','2222222.000001','9999999999.999999','NaN',''] as $bad) {
    try {
        Payments::quote($bad,'1');
        throw new RuntimeException('Bad amount accepted');
    } catch (InvalidArgumentException $expected) {}
}
verify(Payments::uri($address,'1.2')==="Triangles:$address?amount=1.200000", 'URI');
echo "SDK checks passed\n";
