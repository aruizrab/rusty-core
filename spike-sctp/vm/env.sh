S=/tmp/spike
vm(){ for k in 1 2 3 4 5 6; do printf "%s\nexit\n" "$1" | timeout ${2:-20} busybox nc ${VMIP:-172.30.1.50} 99 2>/tmp/ncerr; r=$?; grep -q refused /tmp/ncerr || return $r; sleep 1; done; }
drun(){ local n=$1; shift; docker rm -f $n >/dev/null 2>&1; docker create --name $n --network n2a --ip 172.30.1.10 --cap-drop ALL --cap-add NET_RAW "$@" >/dev/null; docker network connect --ip 172.30.2.10 n2b $n; docker start $n >/dev/null; }
cut_on(){ nft add rule bridge cut f iifname tapa ip protocol sctp drop;  nft add rule bridge cut f oifname tapa ip protocol sctp drop; }; cut_off(){ nft flush chain bridge cut f; }
