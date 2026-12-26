#!/sbin/sh
# spacewar: start USB mass storage (whole sda) from Lineage Recovery.
# Same steps and order as the ms_on.sh proven on the device.

# Errors are fine when nothing is mounted.
umount /data 2>/dev/null
umount /metadata 2>/dev/null
umount /sdcard 2>/dev/null

setenforce 0

# Lineage Recovery does not create the function instance itself.
mkdir -p /config/usb_gadget/g1/functions/mass_storage.0

echo 0xEF > /config/usb_gadget/g1/bDeviceClass
echo 0x02 > /config/usb_gadget/g1/bDeviceSubClass
echo 0x01 > /config/usb_gadget/g1/bDeviceProtocol

# "exists" on a second run is fine.
ln -s /config/usb_gadget/g1/functions/mass_storage.0/ /config/usb_gadget/g1/configs/b.1/ 2>/dev/null

echo /dev/block/sda > /config/usb_gadget/g1/configs/b.1/mass_storage.0/lun.0/file
echo 0 > /config/usb_gadget/g1/configs/b.1/mass_storage.0/lun.0/cdrom
echo 0 > /config/usb_gadget/g1/configs/b.1/mass_storage.0/lun.0/removable
echo 0 > /config/usb_gadget/g1/configs/b.1/mass_storage.0/lun.0/ro

# Binding the controller again drops this adb connection for a moment.
sh -c 'echo > /config/usb_gadget/g1/UDC; echo a600000.dwc3 > /config/usb_gadget/g1/UDC' &

echo "mass storage started: /dev/block/sda"
