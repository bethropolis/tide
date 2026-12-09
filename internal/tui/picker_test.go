package tui

import "testing"

func TestPickerCountLabel(t *testing.T) {
	tests := []struct {
		name     string
		filtered int
		selected int
		want     string
	}{
		{"empty", 0, 0, ""},
		{"first of one", 1, 0, "1/1"},
		{"first of three", 3, 0, "1/3"},
		{"last of twelve", 12, 11, "12/12"},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			p := &Picker{Filtered: make([]PickerItem, tc.filtered), SelectedIndex: tc.selected}
			if got := p.countLabel(); got != tc.want {
				t.Errorf("countLabel() = %q, want %q", got, tc.want)
			}
		})
	}
}
