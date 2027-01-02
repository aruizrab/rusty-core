# random runs of the script for switches, in two halves
P=/tmp/sw/gn-core; cd /home/user/rusty-core
python3 scripts/random-scenarios.py $P --first $1 --count $2 --step "who: west, do: switch_off" --step "who: west, do: switch_off, for: 200ms" --step "who: west, do: switch_off, for: 5s" --step "who: east, do: switch_off, for: 12s" --step "who: [west, east], do: switch_off, for: 3s" --step "who: west, do: switch_on, for: 3s" --step "who: east, do: switch_on"
